# The Rust control plane (`apps/server`)

The API is moving from TypeScript (`apps/api`) to Rust (`apps/server`, the
`autopilot-server` binary), one route group at a time. During the move both
run, and nothing outside notices which one answered.

```
native app, worker, MCP clients
        │  one port (PORT, default 3001)
        ▼
autopilot-server ── ported routes ──────────────► sqlx pool ─┐
        │                                                     │
        └─ everything else, unchanged ─► TypeScript API ─────┤  one database
           (HTTP, server-sent events,     (child process on  │  DATABASE_URL, or
            git transfers, WebSockets)     a loopback port)   │  embedded PGlite
                                                              ▼
```

- **The server owns the port and the database.** It starts the TypeScript API
  as a child on a private loopback port, gives it the database's URL as its
  `DATABASE_URL`, waits for it to answer, and restarts it if it exits. The
  child stops itself if the server disappears, even after a `kill -9`
  (`AUTOPILOT_SUPERVISOR_PID`).
- **Unported requests are forwarded unchanged** (`src/proxy.rs`): bodies
  stream both ways, so `/api/stream` and the git transfers this server leaves
  to it pass through as they are produced, and the worker's WebSocket (`/api/worker`) is joined end to
  end. A path the server owns with a method it does not handle is forwarded
  too, so a group can move one handler at a time.
- **Auth is the same configuration on both sides.** The server checks its own
  routes (`src/auth.rs`, a port of `domain/auth.ts`); the TypeScript API checks
  the ones it is forwarded.
- **The server applies the schema** at every start, before anything reads
  the database and before the TypeScript API starts (`db::boot_database`):
  the tables, the migrations, then the indexes, from
  `packages/contracts/src/database` (`schema.sql`, `migrations.sql`, one
  migration per `-- migration` line), which the TypeScript API reads too
  (`@autopilot/contracts/database`) and applies again when it starts, a
  no-op by then. The same boot backfills the workstream chat columns and
  seeds the tool catalog (`builtin-tools.json`, `tools::seed_tool_catalog`).
  Moving an older build's `planning_events`, `planning_turns` and
  `design_executions` into the chat store stays with the TypeScript API
  (`migrateChatStore`, `migrateChatTurns`); with no TypeScript API
  ("Running without the TypeScript API") a database that still has them is
  refused at start.

The Docker image's API target runs `autopilot-server` the same way: it finds
the checkout at `AUTOPILOT_REPO_ROOT=/app` and starts the TypeScript API from
it. Its base is Debian 13, since the embedded PGlite engine needs glibc 2.38
or later. A route that exists only in Rust therefore answers on the cluster
too and needs no TypeScript copy.

Every response carries `x-autopilot-served-by: rust` or `typescript` (or
`plugins` for a built-in plugin's route with `AUTOPILOT_PLUGIN_HOST=rust`), so a
failing request on a deployed control plane says which side answered it. Both
log to the container: `[server]` lines are Rust's, `[api]` lines
TypeScript's. The smoke test (`deploy/docker/smoke-test.sh`) checks that both
started, that health is answered by Rust and an unported route by TypeScript,
and that a Rust-only route answers.

## The database

With `DATABASE_URL` set (the cluster), both sides use that Postgres.

Without it, the server runs embedded PGlite (the `pglite-rs` crate) in
multi-process mode. That gives real Postgres sessions on a private unix socket,
which is how the TypeScript API shares the database. The files are in
`DATA_DIR/pgdata-native`.

The engine is PostgreSQL 17 compiled natively. The WebAssembly PGlite the
TypeScript API used on its own writes PostgreSQL 18 files to `DATA_DIR/pgdata`,
and 17 cannot open them. So the first start over such an install copies it:

1. `apps/api/src/maintenance.ts` brings the old database up to this build's
   schema.
2. `apps/api/src/export-to-postgres.ts` copies every row into the new one and
   checks the counts and fingerprints.

`pgdata` is never written, and the files beside it (repositories,
attachments) stay where they are. If the copy fails, the half-made
`pgdata-native` is removed so the next start tries again.

The copy is not ported: reading PostgreSQL 18 files needs the WebAssembly
engine, which only the Node tools load. It is a one-time step for installs
that predate the native engine, so it goes with `apps/api`: a build without
the TypeScript API (`AUTOPILOT_LEGACY=off`, and the build after the
deletion) refuses a data directory whose `pgdata` was never moved and says
to start it once with a build that has the copy.

The engine's PostgreSQL runtime is unpacked once into the system temp
directory. macOS's temp cleaner can later remove its files, so a runtime
missing its core files is removed at start and unpacked again
(`src/pglite_runtime.rs`).

`AUTOPILOT_API=typescript pnpm dev` still runs the TypeScript API alone, over
`pgdata`. The routes ported to Rust are missing there, and after the copy that
database no longer sees new work, so use it only to debug the TypeScript API
itself.

## Moving a route

1. Port the handler into `src/routes/<group>.rs` and its logic into
   `src/domain/<module>.rs`, one module per TypeScript module with the same
   names. Contract types and rules come from `autopilot-contracts`. A
   contract helper the server needs and the crate lacks is added to the crate
   (with the TypeScript side and the fixtures), never written here.
2. Match the TypeScript answer exactly: the same status codes, error wording
   and JSON. Strings are measured and cut in UTF-16 units (`js::truncate`,
   `js::trim`), and timestamps are written as `Date#toISOString` does
   (`db::iso`).
3. Add the group's requests as a group of its own
   (`Check::new(server, "<group>")`, from `tests/support/parity.rs`), in the
   area's own test file (`tests/parity_<area>.rs`, one `#[tokio::test]` that
   starts its own server; `tests/parity.rs` holds the groups moved so far).
   Its requests run one after another, using the ids earlier answers
   returned. Record the TypeScript handler's answers with
   `PARITY_RECORD=typescript cargo test -p autopilot-server --test parity_<area>`,
   then run it without the variable: the Rust answers must equal the
   recording (`tests/fixtures/parity/<group>.json`; generated ids and
   timestamps are masked). Check it catches a difference by changing one
   message and watching it fail.
4. Delete the TypeScript handler, its HTTP tests, and the TypeScript code
   only that handler used (`tsc --noUnusedLocals` in `apps/api` lists what is
   left orphaned). A TypeScript test of behaviour that still runs there sets
   its rows up in SQL, as the Rust route stores them (the tool library's
   helpers are in `apps/api/src/domain/testing.ts`). From then on the route
   exists once.
5. Logic other TypeScript code still calls stays in TypeScript until those
   callers move too. Say so in the Rust module's header, as
   `domain/routing.rs` does for `resolvePolicyRoute`.

## Changing a ported route

Change the Rust only. If what the route answers changes on purpose, record
the new answers with `PARITY_RECORD=rust cargo test -p autopilot-server --test
parity` and read the fixture diff before committing it: it is the change
clients will see. A fixture diff nobody intended is a regression.

The recordings also change when something a route reports changes elsewhere,
such as a new built-in tool, plugin or default layout tab; re-record the same
way.

### Live transcripts

A scenario that needs workers, runs and turns (a full run, a workstream
chat, the stream) is compared as a transcript: the steps it took and the
rows and frames each left. The TypeScript side's transcript is recorded in
`tests/fixtures/parity/live/<name>.json` (`support::parity::typescript_transcript`)
and each Rust side is compared with it step by step (`compare_transcripts`);
the TypeScript run is not repeated. `PARITY_RECORD=typescript` with
`PARITY_RECORD_GROUPS=live/<name>` records it again from TypeScript, and
`PARITY_RECORD=rust` writes the first Rust side's transcript after a
deliberate change.

State that lives only in the TypeScript API's memory is published for the
server rather than worked out twice. The plugin runtime writes what the
plugins in effect provide to `plugin_runtime` after every reload
(`PluginsInEffect`: the keys of their tools, which decide a tool's
`executable`; the trackers with their labels; the forges with the hosts they
own, as `remoteHostsContaining`; and each installed plugin's server status,
`running`, `failed` with its error or `off`, with the trackers it provides),
and the server reads it (`plugins::plugins_in_effect`). What a tracker computes for one connection
from its config, credentials and last status (its public config,
`configured`, its auth state, and when that auth state changes on its own, as
an OAuth token expiring) is plugin code, so the TypeScript side stores the
result on the row, `project_integrations.published` (`PublishedIntegration`,
never a secret), on every reload and after every write to a connection or to
a credential its tracker shares (`publishIntegrationViews`). A new writer to
`project_integrations` must call it too; a Rust writer asks the plugin host
(`PluginHost::publish_integrations`, the built-in host's
`integrations.publish` with the row's `id` or a `provider`). A ticket's delivery (who owns
its status) needed nothing more: it is the contracts'
`project_task_delivery` over those two records, the trackers' labels and
each connection's published view, so no tracker rule had to be published
for the board. Tables a route
needs, such as the core tool handlers and the secret names a tool may
reference, move into the contracts instead, where both languages read one copy.

A write the TypeScript side broadcasts on its event bus (`store.bus` →
`/api/stream`) moves with the stream bridge (below): the server announces it
and the TypeScript API publishes what its bus would have.

## Moving a command

Most writes are commands: `POST /api/commands` with `{ type, payload }`. The
server owns that route and reads `type`. A type in `domain::commands::PORTED`
is parsed (`autopilot_contracts::commands::parse_command`, which already knows
every type's payload), run and recorded under its `x-idempotency-key` here;
any other request is forwarded unchanged, and the TypeScript API handles its
key. Both sides read and write the same `command_log`, so a key recorded by
either replays on the other.

Moving one is moving a route: port the case of `CommandService.execute` into
`domain::commands::execute`, add its type to `PORTED`, publish what the
TypeScript case emitted (see below), and add its payloads to the parity test's
`commands` group and record them, including the refusals. The TypeScript case
stays, because TypeScript callers still run commands in process (the MCP
endpoint, auto-update); it is deleted when they move.

## Announcing writes: the stream bridge

Open clients hold `/api/stream`, which the TypeScript API serves from its
in-memory bus by default (`AUTOPILOT_STREAM`, below). A write this server
makes reaches them through Postgres:

- `stream::publish` sends `NOTIFY autopilot_stream` inside the transaction
  that made the write. Postgres delivers it only on commit, so a rolled-back
  write is never announced.
- A stored chat row travels as a pointer (`{ kind: "chat", seq }`), which the
  listener reads back and publishes in full. A stored workstream row travels
  as `{ kind: "event", seq }` and a refreshed projection as `{ kind:
  "workstream", workstreamId }`; the listener publishes the row as `kind:
  "event"` and the workstream's view as `kind: "workstream"`, which is what
  the TypeScript `EventStore` emits for its own appends, so the worker hub,
  PM reports and agent threads react to them too. A refresh hint
  (`projects`, `planning`, …) travels as it is. Payloads stay far below
  Postgres' 8000-byte limit. The shapes are
  `packages/contracts/src/stream.ts` and `crates/contracts/src/stream.rs`.
- `apps/api/src/domain/stream-bridge.ts` listens whenever the API runs over a
  Postgres URL, and publishes messages one at a time in delivery order, so a
  hint never overtakes the row it follows.
- `domain::store::append_chat` stores a chat row and announces it in one
  transaction. `domain::store::append_workstream` stores workstream rows,
  refreshes the projection (`domain/projector.rs`, a port of `project` and
  the projection write) and announces both in the caller's transaction. It
  takes the same advisory lock as the TypeScript `EventStore`
  (`pg_advisory_xact_lock(hashtextextended(id, 0))`), so appends from the two
  languages to one workstream serialize, and writes the same rows;
  `tests/parity_workstream_events.rs` appends the same events through both
  and compares every projected row after each step. The TypeScript API keeps
  its own projector for its appends and the rebuild at boot.

A ported write that changes what a client shows publishes the same message the
TypeScript handler emitted. `tests/parity.rs` holds `/api/stream` open and
checks the messages arrive.

The same channel carries two messages that are not for clients. `{ kind:
"ticket-access", projectId }` says a project was granted a value
(`config.value.save`); the planning service starts the tickets whose
discovery was waiting for it. With both switches at `rust` this server does
that itself after the command (`discovery_requests::after_command`, then
`planning_actions::resume_requested_tickets`), and the TypeScript listener
ignores the message (`useServerTicketAccess`).
`{ kind: "runtime-control", runtimeId, action }` (`approved`, `limit`, or
`disconnect` with a close `code` and `reason`). The worker hub, which holds
the runtimes' live connections in the TypeScript API, acts on it: it trusts
an approved connection, rereads a limit, or closes a rejected or removed
runtime's socket. The runtime routes send it in the decision's transaction,
so a rolled-back decision never disconnects anyone.
`{ kind: "runtime-control", action: "push-vault" }` names no runtime: the
vault or a subscription account changed, so the hub sends every approved
connection a fresh vault copy. The broker routes send it in the write's
transaction.
The hub reads the committed approval and limit rather than trusting an old
notification. After every bridge reconnect it reconciles all live workers
and pushes the vault again, so decisions missed during a connection gap
still take effect. A failed reconciliation reconnects and retries. When this
server holds the sockets (`AUTOPILOT_WORKER_HUB=rust`, below) it acts on its
own decisions directly, and the TypeScript hub only rereads the limit.

## The stream

`/api/stream` is the server-sent events every client holds.
`AUTOPILOT_STREAM` says who serves it:

| Value | `/api/stream` |
|---|---|
| `rust` | This server (`routes/stream.rs`, over `stream::StreamHub`) |
| `typescript` (default) | Forwarded unchanged to the TypeScript API, which serves it from its in-memory bus, exactly as before |

Changing it needs a restart and nothing else. The server hands the value to
the TypeScript API it starts; one it did not start
(`AUTOPILOT_LEGACY_API_URL`) always gets `typescript`, since that API would
not send its messages here. The default stays `typescript` until the Rust
stream has run on the cluster.

With `rust`, the publishing side stays and the listening side moves:

- **Every announcement goes through Postgres.** This server's writes already
  did (above). The TypeScript publishers call `EventStore.publish`, which
  emits on the in-process bus as before and, with `rust`, queues the message
  for `NOTIFY autopilot_stream_api` (`forwardToStream` in
  `stream-bridge.ts`). The queue sends one at a time in publish order, and
  the publishers emit after their write committed, so a hint never overtakes
  the row it follows. A message goes whole (`{ kind: "message", message }`)
  when it fits under Postgres' 8000-byte limit, so this server publishes
  exactly what TypeScript published; a larger one goes as a pointer (a row by
  `seq`, a workstream or note capture by id) that this server reads back.
  The TypeScript API has a channel of its own because its bridge listens on
  `autopilot_stream` only: it never republishes its own messages.
- **The TypeScript bus stays** for the consumers in that process (the worker
  hub, PM reports, agent threads). The bridge still republishes this
  server's announcements on it, and still acts on `runtime-control` and
  `ticket-access`. What those consumers publish in turn reaches clients
  through `publish` like anything else. Only the bridge's republishing emits
  on the bus without forwarding.
- **This server listens on both channels on one connection**
  (`StreamHub::listen`, before it accepts requests), so Postgres delivers
  them in commit order. One task reads each notification
  (`autopilot_contracts::stream::read_bridged_message`), skips
  `runtime-control` and `ticket-access`, reads pointers back
  (`store::event_message_at`, `chat_message_at`,
  `views::load_workstream_view`, `note_capture::get`), and hands each message
  to every open stream in delivery order.
- **A stream is the TypeScript route's.** It sends `retry: 1000`; takes the
  later of `?cursor=` and `Last-Event-ID` (`Number(x) || 0`); subscribes,
  then replays every row after the cursor a page of 1000 at a time
  (`store::replay_since`: workstream rows as `event`, other chats' as
  `chat`, each with its seq as the SSE id); sends `{ kind: "snapshot" }`
  (`views::load_snapshot`); then the messages that arrived meanwhile, less
  the rows the replay sent; then each live message. A failed replay or
  snapshot (a cursor that is no whole number fails its query) skips both and
  the stream goes on live, as TypeScript's `catch` did. `: ping` every 20 s,
  and the same headers.

What differs with `rust`:

- A message too large to send whole is read back, so a workstream or capture
  view is as it is by then, not as of the write: a later state, never an
  older one. A row is the same either way.
- `NOTIFY` has no replay. When the listening connection drops (the bridge
  has the same gap), every open stream is closed, and its client reconnects,
  is replayed from its cursor and gets a fresh snapshot. A stream that falls
  8192 messages behind is closed the same way instead of skipping any.
- The answer carries `x-autopilot-served-by: rust`, and with auth off the
  CORS headers every Rust route sends (the TypeScript route wrote its own
  headers and sent none).

`tests/parity_stream.rs` makes the same writes against a control plane with
each value and requires the same ordered frames (generated ids and
timestamps masked): the opening; a TypeScript route's and a Rust command's
workstream event with its projection; a Rust chat row and its hint; a
TypeScript note capture and its routing; hints from both sides; a burst of
rows and hints in one Rust transaction, which must arrive interleaved and in
order; concurrent TypeScript archives, each row before its workstream's
view; and reconnecting with `Last-Event-ID`, `?cursor=`, both, a cursor past
the end and cursors that are no whole number. The stream checks in
`tests/parity.rs`, `tests/parity_commands.rs` and
`tests/parity_workstream_events.rs`
pass under both values.

## The worker hub

Workers hold one WebSocket each, `/api/worker` (the protocol is
`crates/contracts/src/worker.rs`). `AUTOPILOT_WORKER_HUB` says who
terminates it:

| Value | `/api/worker` |
|---|---|
| `rust` | This server (`domain/worker_hub.rs`, `routes/worker.rs`) |
| `typescript` (default) | Forwarded end to end to the TypeScript `WorkerHub`, exactly as before the hub moved |

Changing it needs a restart and nothing else. The default stays
`typescript` until the Rust hub has run on the cluster; set
`AUTOPILOT_WORKER_HUB=rust` to try it, and remove it to fall back. A TypeScript API that this server
did not start (`AUTOPILOT_LEGACY_API_URL`) always gets `typescript`, since
the link below needs a secret the server hands its own child.

With `rust`, the hub is split by what each side can do faithfully today:

- **This server owns the connection.** It accepts the socket and answers
  `hello` itself: the worker token (`auth::worker_authorized`), the device
  key and approval (`domain/runtime_identity.rs`, the database half of
  `runtime-identity.ts` over the contract's state machine), a second process
  under a connected runtime id (refused with 4009 when the first still
  answers a ping), the `runtimes` row (`online`, the last known model lists
  kept), and `hello.ok` with the vault copy an approved key may open. It
  marks the row `offline` when the socket closes. The operator's decisions
  act on the live connection directly: the runtime routes and the broker
  routes call the hub after they commit (approve sends `plugins.update` and
  admits the socket to dispatch; reject and remove close it with 4003 or
  4004; `push-vault` sends every approved socket a fresh `vault.update`).
  The `runtime-control` notification is still sent, for the `typescript`
  hub and for the limit, which the TypeScript side rereads.
- **This server owns the workstream leases' lifetime** (`domain/lease_fence.rs`,
  over the lease table below): it fences and renews every workstream lease
  message before the TypeScript hub sees it (a stale one gets `stale lease
  epoch for run …` here and goes no further), answers heartbeats itself
  (renewal, the resume of an interrupted run, `last_seen`), expires leases
  whose time ran out (the run is interrupted, then requeued or parked; the
  link's `released` frame frees the slot in the TypeScript hub), adopts a
  reconnecting worker's leases before the TypeScript hub hears of the
  connection, and rebuilds them at boot (`recover`, before any worker is
  admitted). The TypeScript hub skips all of these for workstream runs
  (`useServerLeases`).
- **This server dispatches** (`domain/dispatch.rs`, "Dispatch" below): it
  decides which connection has a free slot, which source's turn it gets next
  and which queued workstream run, and asks the TypeScript hub to build each
  grant.
- **This server relays the virtual desktop.** The kept desktop's viewer
  (`GET /api/workstreams/:id/desktop`, `…/frame`, `POST …/resume`,
  `…/suspend`, `…/input`) and the agent's `POST /api/agent/tools/desktop/:op`
  are answered here (`domain/virtual_desktop.rs`): the hub sends
  `desktop.exec` to the connection holding the run's computer, only if its
  hello advertised that kind of desktop, and takes the worker's
  `workspace.exec.result` for that request id before the link sees it. A
  request still waiting when the socket closes is answered as the
  TypeScript hub answered it. With `typescript` these routes are forwarded
  and `virtual-desktop.ts` answers them through the TypeScript hub.
- **This server answers what a worker says about its computer.** The
  commands that ask a worker to change its machine and wait
  (`sandbox.install`, `harness.install`, `harness.models.refresh`;
  `domain/runtime_commands.rs`) send their request here, to the named
  runtime or else `rt_local` or the one connected longest, and take the
  result before the link sees it: an install's sandbox and a refresh's model
  lists are written into `runtimes.capabilities` (`domain/runtime_reports.rs`)
  before the command answers, and a disconnect answers `The runtime
  disconnected while …`. A worker's `credentials.report` and
  `credentials.usage` are recorded here, and `broker.token` is answered here
  with `credential_broker::mint_usage_token` (`mintUsageToken`), to that
  socket only. A result for a request the TypeScript hub sent still goes to
  it.
- **This server runs the agent's investigation tool.** Every operation of
  `POST /api/agent/tools/investigate/:op` (`targets`, `request`, `propose`,
  `run`, `read`, `watch`, `output`, `stop`, `note`, and `status`, which is
  Rust under both values) and the watching bar
  (`GET /api/workstreams/:id/investigations/watches`,
  `POST /api/investigations/watches/:id/stop`) are answered here
  (`domain/investigate.rs`, a port of the `Investigations` class): the hub
  sends `investigate.exec` to an approved connection whose hello advertised
  `investigate` (`investigateLive` for a command carrying a grant's
  credential), hands each `workspace.exec.progress` line of a streamed one
  to its watch, and sends `investigate.stop`; a watch is this process's
  memory, as it was the TypeScript API's. The user's computer ("my
  computer") is the machine id the app sends on its own `POST`s
  (`x-autopilot-machine`), which this server records too
  (`domain/user_computer.rs`). With `typescript` these routes are forwarded
  and `investigate.ts` answers them through the TypeScript hub.
- **The TypeScript API keeps the rest of the runs.** Building a grant, the
  turn sources (workstream runs, plugin nodes, planning,
  design, supervisor), a run's events and completion, the other requests
  that wait for an answer (`workspace.exec`) stay in the `WorkerHub` class.
- **This server decides the workspace mode.** `hello.ok` names its own
  probe (`DATA_DIR/install-id`, written as `ensureInstallId` did), and the
  worker's `workspace.probe` is answered here (`WorkerHub::on_probe`, a port
  of `modeFor`): `shared` when it read the same id, else `git` when it
  advertised the git transport and this git has `http-backend`, else `none`
  (connected, no leases). A connection that just became `git` is sent
  `desktops.release` (when it runs desktops) and `workspaces.release` for the
  2000 most recently finished workstreams (`releaseFinishedOn`). The probe
  frame is not forwarded; the TypeScript hub is told the mode (`mode`) for
  the grants and relays it still builds.
  A grant is built from some thirty TypeScript modules, including forge
  plugin code (`sealedForgeAccess`), and a completion ends in
  `CommandService.completeRun` and the repository manager's fast-forward;
  both read and write the same lease rows this server does.
- **The link.** The server connects to the TypeScript API's loopback port,
  `GET /api/internal/worker-hub` upgraded to a WebSocket and authenticated
  by `x-autopilot-hub-link`, a secret the server gives its child in
  `AUTOPILOT_WORKER_HUB_LINK_TOKEN` (the TypeScript API accepts the link only
  when that variable is set, and then serves no `/api/worker` of its own).
  Over it the server reports `connected` (the hello's text and whether the
  key is approved, after `hello.ok` was sent), each later worker frame
  (`message`, its text unchanged), `approved` and `closed`; the TypeScript
  hub keeps a mirror entry per connection whose socket sends `send` and
  `close` frames back. The server also sends `released` (a runtime id and a
  workstream) when it expired a lease, so the hub frees that slot and
  announces the chat, and `mode` (a connection and its workspace mode) after
  each probe. The TypeScript hub sends `config` (the heartbeat interval
  `hello.ok` carries, and the turn sources in their round-robin order) and
  `plugins` (the worker halves of the installed plugins, resent on every
  reload; ignored with `AUTOPILOT_PLUGIN_HOST=rust`, where this server's
  plugin host packages them itself) when the link opens, and `push-vault` for
  the TypeScript vault and account commands. Dispatch adds two requests the server sends with an `id`
  that the hub answers with the same `type` and `id` (or an `error`):
  `dispatch-state`, `grant` and `start-project-task`; and the hub's `wake`. A mirror fetch or
  clone from a forge's remote asks `git-env` (a `remoteUrl`), answered with
  that forge plugin's git environment (`forgeGitEnv`) for that one command;
  the server never stores it. With `AUTOPILOT_PLUGIN_HOST=rust` too, none of
  `dispatch-state`, `grant` and `git-env` is sent: dispatch counts every
  source from its rows and reads the mode the hub keeps per connection, and
  the git environment comes from this server's plugin host
  (`PluginHost::try_forge_git_env`). The TypeScript callers that run
  in process (task, cancel, message and archive commands, the chat engine,
  planning, workflow dispatch, approvals) reach a worker exactly as before,
  through the `WorkerHub` methods; only the socket under them is a frame on
  the link. A worker's events reach the TypeScript consumers (PM reports,
  the chat engine, discovery) on its own bus, because its turn sources still
  append them.
- **Restarts.** Until the link is open the server holds a worker's `hello`
  (up to 30 s, then closes with 1013 so the worker reconnects). When the
  link drops (the TypeScript API restarted and forgot its connections and
  the requests waiting on them) the server closes every worker socket with
  1012 (with the TypeScript hub the socket just drops), and the workers
  reconnect and re-adopt their runs. The leases themselves are rows, so they
  survive it.

### Mirror writes

A repository's bare mirror (`DATA_DIR/repos/<repoId>.git`) is written by
both processes: this server (`repo_manager::Mirrors`: clone, config rewrite,
`setRemote`, branch and base fetches, fast-forward) and the TypeScript
`RepoManager` (all of those, plus the checkout writes the runs make). Every
write holds the mirror's Postgres advisory lock,
`pg_advisory_lock(MIRROR_LOCK_KEY)` over the mirror's directory name (the
key is in the contracts), for the whole git command:

- The TypeScript side takes it inside its in-memory per-mirror queue, on a
  pool of its own (`mirrorLocks`, `MIRROR_LOCK_CONNECTIONS` = 3, which the
  embedded engine leaves room for), only over a Postgres URL; the embedded
  WebAssembly database has no second writer.
- This server queues per mirror in memory too, so a long clone elsewhere holds
  one of its connections, not one per waiting request. A holder dropped
  mid-write closes its connection rather than return it to the pool, which
  releases the lock.

A fetch or clone needs the remote's credential. The local fallback has none;
for a remote a forge owns (`plugin_runtime`'s forges, as `providerForRemote`)
the server asks its plugin host with `AUTOPILOT_PLUGIN_HOST=rust`, and the
TypeScript API over the link (`git-env`) otherwise. With the
`typescript` hub there is no link, so such a request is forwarded to the
TypeScript handler instead.

`tests/parity_git.rs` holds a mirror's lock from the test process and
requires a Rust and a TypeScript diff read to wait for it before rewriting
the mirror's config, then to both answer the same.

### Dispatch

With `rust` the server runs the dispatcher; with `typescript` the TypeScript
hub's `dispatch` does the same steps itself, unchanged. A pass, as
`WorkerHub.dispatch` did it:

1. **Slots.** A connection takes leases when it is approved, open, and its
   workspace mode (decided here from the worker's `workspace.probe`, "The
   worker hub" above) is `shared` or `git`. Its capacity is `agents_per_computer` over the
   `runtimes` row and `AUTOPILOT_MAX_CONCURRENT_RUNS`; its adapters are the
   offered ones (`offered_capabilities`). Connections are visited in the
   order their runtime id first connected.
2. **What is held.** A slot counts the runtime's active `leases` rows plus
   the planning, design, node and supervisor turns it holds. Those turns'
   leases live in the TypeScript services' memory, not in a table, so moving
   their accounting to Postgres would mean moving those services; instead
   the server asks for them at the start of every pass (`dispatch-state`:
   each connection the hub holds, with its mode and that count). Counting
   afresh each pass replaces the hub's running counter, which it adjusted on
   every grant, completion, expiry and cancellation; the two agree whenever
   the counter was right. With `AUTOPILOT_PLUGIN_HOST=rust` design turns are
   this server's ("A design turn's lifecycle", below): it counts the
   runtime's `running` design `chat_turns` rows itself, and the TypeScript
   hub leaves design out of `dispatch-state`; node turns are counted from
   `node_turns` here too ("The board's starts and node turns"), and
   planning, breakout, canvas and supervisor turns from their rows, which
   `dispatch-state` leaves out ("Supervisor and voice turns in Rust").
3. **Which turn.** For each connection with a free slot, the sources are
   taken round-robin from a cursor kept across passes (`claimFairly`); one
   grant per connection per round, rounds until nothing more is granted, and
   at most ten passes per wake. For `workstream` the server selects the
   candidates itself: the 50 oldest `queued` or `recovering` runs, minus
   those whose workstream has a run in flight and those whose adapter the
   computer does not offer, and asks for them one at a time
   (`grant` with a `runId`). For the other sources it asks for that source's
   next turn (`grant` without one): their queues are those services'.
4. **The grant.** The TypeScript hub builds it exactly as before
   (`WorkstreamTurnSource.claimRun`, the per-candidate half of `claimNext`;
   or the source's `claimNext`): it can refuse a candidate, recording why it
   waits (another computer holds its unpushed commits, the vault, the
   workspace mode, a mirror still cloning) or failing it, and the server
   moves on to the next. It answers with the frame to send, already in the
   connection's transport, or null. The server sends it.
5. **When.** The TypeScript hub still decides when a pass is due (a queued
   run, a `board`, `planning` or `design` hint, a connection, an approval, a
   probe, a completion, an expiry, its five-second sweep) and sends `wake`
   where it used to dispatch; it still runs its own tick for the turns its
   sources expire and the runs paused on a usage limit. The server also
   dispatches when the link opens. A failed pass is retried two seconds later.
   With `AUTOPILOT_PLUGIN_HOST=rust` too the server decides it itself
   (`WorkerHub::run_bridge`): it listens on the stream bridge for `run.queued`
   and the `board`, `planning` and `design` hints, and dispatches on a hello,
   an approval, every lease it ends and a five-second sweep; the hub's `wake`
   then only adds passes.

### A workstream run's lifecycle with the plugin host

With `AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust` this server
also builds every workstream run's lease and takes its events; with either
switch at `typescript` nothing below changes and the TypeScript hub does it
as before.

- **The grant** (`domain/workstream_grant.rs`, a port of `claimRun`,
  `claimCandidate` and `grant`): the waits a candidate is refused for
  (another computer holds its unpushed commits, the vault, the workspace
  mode), the account's credential (`harness_credentials::lease_credential_for`),
  the workspace mode and its `workstream.workspace.chosen` event, the
  harness still being allowed (`assertStillRunnable`), the checkout (a fresh
  base, `Mirrors::reset_to` under the mirror lock, the `worktrees` row), the
  `git` block of a mirror or forge lease with the forge credential sealed by
  the plugin host (`sealed_forge_access`), the project's vault files and
  MCPs, the run's tool grants (`tools::resolve_lease_tool_grants` with the
  plugin host's `lease_tools` and `agent_instructions`, then
  `pin_lease_tools`), the billing and broker capability, the attachments,
  the task snapshot and the kickoff task with its design handoff
  (`design_handoff.rs`), the ticket, playbook, status, repository-switch,
  investigation, desktop and discovery prompts, the memory injection, the
  context snapshot (`run_context_snapshot.rs`), the `leases` row, the
  checkpoint, and `run.leased` (and `run.resumed` for a recovered run). A
  failure fails the run as `failUnleasedRun` did (a missing design keeps
  its code). The `grant` frame is not sent for workstream runs; the server
  sends `leased` so the TypeScript hub's agent slots (`capacityRefusal`)
  still count the lease, and announces the workstream's chat itself.
  Preparing a `mirror` workstream's repository (`prepareWorkstream`: the
  mirror, a fresh base and the branch with its fork point) runs in the
  background here (`domain/workstream_prepare.rs`), once per workstream at a
  time, and wakes dispatch when the clone is done; a failure fails the queued
  runs with the clone's words and records `workstream.workspace.failed`. What
  a restart left unprepared resumes at start, and the TypeScript API no longer
  does (`preparePending`). `tests/parity_prepare.rs` holds a clone and a
  failed one to the TypeScript API's, with the Rust lifecycle and with no
  TypeScript API.
- **Events** (`domain/workstream_turns.rs`, a port of `onEvent`): fenced,
  then stored with `store::append_workstream` before the worker's next
  frame is read, with the run's fetched base, the project MCP report and
  its `projects` hint, the checkpoint fold (`observe_checkpoint_event`) and
  the harness session row. They reach the TypeScript consumers (PM reports,
  the chat engine, agent threads, discovery) through the stream bridge.
- **The completion** (`domain/run_completion.rs`, a port of `completeRun`):
  the lease is ended by the fence here, so its git token stops working
  before the pushed ref is read; the pushed commit is fast-forwarded into the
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
  archived here); the change request opened, or the open one pushed, on the
  forge (`workstream_lifecycle::auto_open_change`); and messages queued
  during the run started as the next turn (`tasks::start_continuation`).
  Afterwards the `runtime` hint, and the link's `released` frame frees the
  slot the TypeScript hub counts for board starts and wakes dispatch.

  A repository switch or hand-off on a ticket starts it again through the
  board's start (`board_start`), and the chat's next pending message is
  delivered by this server's chat engine (`chat_engine::turn_ended` with the
  workstream surface). The `turn-ended` bridge frame, the `complete-run` link
  request and the stream `barrier` are gone.

  The steering interrupt flag (a run a steering message stopped keeps its
  partial work) is a row, `run_steering_interrupts`, written by
  `stopForSteering` (`workstream_messages::stop_for_steering` with both
  switches) and read and removed by whichever side completes the run; the
  TypeScript hub reads it for the worker's `keepWork` when it relays the
  `cancel-run` the stop sends. With both switches the server hears that
  `cancel-run` on the bridge itself (`WorkerHub::cancel_run`, the same row
  for `keepWork`) and the TypeScript hub ignores it. While the row is there
  the stopped run still holds its chat (`turn_store::active_turn`, the
  TypeScript `activeTurn`), so the steer waits as a pending message and the
  run's end delivers it, on top of the work the run kept, once.

#### Messages to a workstream

With both switches at `rust` a message to a workstream's agent runs here
(`domain/workstream_messages.rs`, a port of `messageWorkstream`,
`stopForSteering` and `interruptWorkstreamRun`): the images stored, the
`user.message` (with an agent thread's `from` and `agentThread`), then the
message queued behind the active run, the run stopped for it, or the
follow-up run started (`tasks::start_continuation`). The workstream chat's
writes run in the chat engine (`chat_engine.rs`, with the workstream
handler): `chat.send`, `chat.stop` (a steer keeps the run's work, a stop is
`run.cancel`), `chat.pending.deliver`, a steering `chat.pending.update`, the
`workstream.message` command (a send without a request key) and the boot's
`resumePending`. Discovery's answers, the CI responder's message and an
agent thread's question to a worker (`agent_threads::ask_worker`) call it
directly. `tests/parity_last_paths.rs` drives a scripted worker through a
workstream chat under the TypeScript hub and the all-rust control plane and
requires the same frames and rows.

`tests/parity_runs.rs` (`a_full_run_is_the_same_whichever_side_runs_its_lifecycle`)
runs one workstream on a real repository through the TypeScript hub, the
Rust hub with the TypeScript grant, and the Rust lifecycle under both
`AUTOPILOT_STREAM` values, and requires the same lease frames and rows: the
grant on its checkout, its events, the completion with its fast-forward, the
merge request opened on a stubbed GitLab (its repository's remote rewritten
to the test's own with `url.<path>.insteadOf`) with the requests it
received, a message queued meanwhile leased as the next run, and that run
pausing on a usage limit.

#### The workstream commands

With both switches at `rust` these commands run here
(`domain/workstream_lifecycle.rs`); otherwise they are forwarded:
`workstream.archive` and `POST /api/workstreams/:id/archive` (the runs
cancelled through `cancel-run`, the checkouts released here and on the
workers through the bridge's `runtime-control` `release-workspaces`, which
this server hears and sends to every approved `git` computer itself
(`WorkerHub::release_workspaces`), the
change request closed on the forge), `workstream.openChange`,
`workstream.markReady`, `workstream.fixConflicts` and
`workstream.unpushed.discard`/`retry`. `tests/parity_run_lifecycle.rs`
holds them to the TypeScript commands' recorded answers with the rows and
events each leaves.

#### Integrating a workstream

With both switches at `rust`, `workstream.integrate` runs here
(`domain/integration.rs`): the rule (`decide_integration`, a port of
`decideIntegration` with its tests), the base fetched under the mirror lock,
the change request read, pushed to and read again until the forge has settled
(`readSettledChange`: six readings, a second apart, or
`AUTOPILOT_CHANGE_SETTLE_MS`), merged through `mergeChangeRequest` on the
plugin host, the mirror's base fast-forwarded (compare-and-swap) and the
workstream recorded as integrated: the forge's merged reading
(`change.observed`, with the forge's `mergedState`, which the built-in host
now reports in each forge's descriptor), `workstream.integrated`, the ticket
moved to Done, `pr.merged` delivered to the workflow and the checkouts
released. A local repository fast-forwards its mirror.

The change-request poller moved with it (`start_change_sync`, a port of
`ChangeRequestSync.start` and `syncAll`): every `AUTOPILOT_CHANGE_SYNC_MS`
(30 s by default, 0 off) it reads each linked, unfinished change request
(`change_sync::read_change`) and syncs the ones the forge reports merged
(`reconcile_merged_change`, the port of `reconcileMergedChange`); a repeated
error is logged once. The TypeScript poller does not start when this server
holds the hub's link and the plugins.

#### The pull-request agent tools

With `AUTOPILOT_PLUGIN_HOST=rust` the agent's `autopilot pr open`
(`POST /api/agent/tools/open-change`, `open-pull-request`, `open-pr`, `pr`
and those names on `POST /api/agent/tools`) is answered here
(`workstream_lifecycle::request_change`, a port of `requestChange`): the run
token and the `pr.open` grant, the investigation run's and an open
discovery's refusals, an already open change request, the forge's `detect`,
the title, the reproduction proved against the ticket's discovery
(`discovery::prove_reproduction` over the contracts'
`reproduction_after_problem` and `reproduction_handoff`), and the `tool.call`
and `change.requested` events the completion reads to open the change
request (`open_change_for`, which pushes and calls `createChangeRequest` on
the plugin host).

#### Resolving approvals

With both switches at `rust`, `approval.resolve` runs here
(`domain/approval_resolution.rs`, a port of `resolveApproval` and what it
calls: `answerDiscoveryAccess`, `answerDiscoveryChoice`, the investigation
module's `resolveApproval`, `precheckAccessApproval` and
`resolveAccessApproval`, `appendApprovalEvents`, `setProjectAutoApprove` and
`releasePendingToolApprovals`). Every kind is handled: an execution approval
queues or cancels its run (and wakes dispatch), a tool approval checks its
run or chat turn is still live and may store an "always allow" rule or switch
the project to auto-approve and release its other pending tool calls, the
investigation and access approvals record their decisions and follow-ups,
and discovery's access requests and choices settle the ticket. Its events go
where the asking turn's conversation is: the workstream, the PM, breakout or
canvas chat (with the `planning` hint), or the design review (with
`design`).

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
handlers call it rather than the TypeScript command. When a discovery answer
arrives after its run ended, the answer is sent to the workstream as the
user's message (`workstream.message`, "Messages to a workstream").

### A design turn's lifecycle

With the same two switches this server is the design turn source
(`domain/design_agent.rs`, a port of `DesignAgentService` over
`domain/turn_store.rs`, the port of `turn-store.ts`); with either at
`typescript` the TypeScript `DesignTurnSource` does it all as before. The
TypeScript hub is told so (`useServerDesignTurns`) and its design source then
counts, expires and recovers nothing.

- **The grant**, when dispatch reaches the `design` source: the oldest queued
  `chat_turns` row whose harness the computer offers; a closed design ticket
  fails it; the account through `check_harness_access_for` with the design
  surface's messages (`DESIGN_ACCESS`); a credential this runtime cannot
  open leaves it queued with its `waiting` reason and a `turn.status` row;
  then `claim_turn` (a new epoch, a run token for tool approvals), the
  billing and broker capability on the turn (`credential_broker::bill_turn`),
  the reviewer's images, the grounding pack's screenshots
  (`design_grounding.rs`, `deliverDesignGrounding`), up to eight earlier
  images, the playbook and the scratch workspace. The server sends the frame,
  tells the TypeScript hub (`leased`) so its agent-slot counter for board
  starts stays right, and announces the chat.
- **Heartbeats and events** are fenced against the row (`fence_turn`, which
  renews it); the agent stream is stored in the design chat and
  `run.progress` sets the turn's progress. A stale fence gets `stale lease
  epoch for run …`.
- **The completion** is handled here (`design_agent::complete`) and nothing
  is forwarded: the fence locks the turn's row until the turn is finished;
  the questions a turn stopped on (`design_artifact_errors.rs`, the port of
  `parseHarnessQuestions` with zod's issues read back into the same
  sentences) finish it waiting for answers; an artifact is repaired,
  validated and recorded by the stage engine (`design_stage.rs`, the port of
  `runDesignStage`) as a `harness-v2` version with its prototype link and
  grounding (`attach_grounding_to_artifact`); a Critique that needs no gate
  queues the Directions turn. Then `released` with `surface: "design"`
  frees the TypeScript hub's agent slot and dispatch runs.
- **The stage engine** (`design_stage.rs`) is the one every design command
  uses: the locks, the mode and pack checks, the design surface's
  `resolveHarness` (`harness_resolver::resolve_design_harness`, over the
  harnesses qualified for the mode and pack that have an account) and the
  account check, then either the queued turn (`DesignAgentService.enqueue`:
  the turn and the reviewer's message in one write, its objective the
  prompt, the output contract (`design_artifact_contract.rs`) and the
  context JSON byte for byte, versions keeping the key order Postgres
  returns their artifacts in), a recorded artifact, or a spec compiled here
  for a picked design (`design_artifacts.rs`, which also compiles the
  handoff a pinned spec becomes). A stage that needs a grounding pack
  collects it here (`design_grounding::collect`, a port of
  `createDesignGroundingCollector`) and stores it on the review: the primary
  repository's merged commit read from its mirror, the component, token and
  convention inventory read with `git ls-tree` and `git show` at that
  commit, and a screenshot of each requested screen through the project's
  playbook `capture` command, run in the checkout this server sees
  (`source_path`), else in the checkout recorded on an online computer
  (`repo_local_sources`, through `workspace.exec`), else in a checkout of
  the base branch an online computer prepares under a checkout lease (the
  tip read with the forge's git environment from the plugin host); with no
  playbook command, headless Chrome on `AUTOPILOT_WORKBENCH_URL`.
- **The design commands** run here (`design_commands.rs`):
  `design.ticket.start` (and the board's start of a design ticket),
  `design.review.start`, `design.stage.run`, `design.prototype.run`,
  `design.message.send` and `chat.send` on a design review (the engine's
  request-key claim, then the design handler's reply), `design.design.pick`
  and `design.gate.decide` (G3 pins the spec, attaches it to the
  implementation ticket and hands it off). `chat.decide`'s gate and pick
  widgets are still TypeScript and run the TypeScript commands, which write
  the same rows.
- **Expiry** fails a turn whose lease ran out (`released` with `surface:
  "design"` frees the TypeScript counter and announces the chat); **at boot**
  every running design turn is failed, as the TypeScript `recover` did.
- **`chat.stop` on a design review** runs here (`hosted_commands::runs_here`):
  the turn is cancelled, the worker holding it gets `cancel`, and the
  TypeScript hub `freed`.

`tests/parity_design_turns.rs` drives one scripted worker through the
TypeScript hub, the Rust hub with the TypeScript source and the Rust source
under both stream values, and requires the same frames and rows: the grant
with its images and grounding, heartbeats and events, a stale and a forged
fence, a completion recording a question, a stopped turn, an expired lease, a
failed completion, turns refused at the grant, a completion recording an
HTML spec with its prototype link, a Critique continued by a Directions turn
(leased at once, its objective compared in full) and an artifact refused for
its format. `tests/parity_design_runs.rs` holds the design commands to the
TypeScript commands' recorded answers with the versions, gates, turns,
tickets and transcript rows each leaves (`design-runs`).

### The lease table

A workstream run's lease is its `leases` row and nothing else; neither
process keeps a copy in memory. Each step is one statement, so the row lock
decides every race between the two processes:

| Step | Statement | Who, with `rust` |
|---|---|---|
| Grant | insert the row, `active`, expiring in `LEASE_TTL` (60 s) | This server with `AUTOPILOT_PLUGIN_HOST=rust` (`workstream_grant.rs`); otherwise TypeScript (`grant`), when this server's dispatcher asks |
| Fence and renew | `update … set expires_at = now() + ttl where id, run, epoch and runtime match and it is active and unexpired returning …`; no row means stale | This server, then TypeScript again for events and completions (only this server with `AUTOPILOT_PLUGIN_HOST=rust`) |
| Complete | the same fence, also setting `completed`, before the pushed ref is read | This server with `AUTOPILOT_PLUGIN_HOST=rust` (`fence_lease_ending`); otherwise TypeScript |
| Expire | `update … set status = 'expired' where active and expired returning …`; a run whose newer lease is active is left alone | This server |
| Adopt, rebuild | renew a lease the reconnecting process still runs, or interrupt it | This server |
| Slots | count `active` rows per runtime | This server (dispatch) |
| Holder | read `active` rows | This server with `AUTOPILOT_PLUGIN_HOST=rust` (`WorkerHub::cancel_run`); otherwise TypeScript |
| Git token (`/api/git`) | read the `active` row whose `git->>'token'` it is | This server (`domain/git_http.rs`) |

A completion and an expiry cannot both win: the fence wants an unexpired
active row, the expiry an expired one. The TypeScript half is
`apps/api/src/domain/lease-fence.ts`, used by `WorkstreamTurnSource` in both
modes; with `typescript` it does every step itself, as the in-memory table
did. The differences from that table: a granted row expires 60 s out, not
30 s (the in-memory copy already allowed 60 s, and every fenced message now
renews the row); a lapsed lease whose run had already finished is marked
`expired` instead of being left `active`; and a lease survives a restart of
the TypeScript API, though with `rust` the link still drops and the workers
reconnect and re-adopt, as before.

`run.cancel` and `run.message` are this server's commands. A cancellation
sends `{ kind: "runtime-control", action: "cancel-run", runId }` on the
stream bridge in its transaction, and the hub tells the worker holding the
lease to stop, with `keepWork` when a steering stop left its
`run_steering_interrupts` row: the TypeScript hub, whichever side holds the
socket, or with both switches at `rust` this server, which hears the bridge
itself.

`tests/parity_runs.rs` drives one scripted worker through both values against
fresh databases (enrolment, approval, a leased run with its heartbeat, events
and completion, renewal, a forged and a stale fence, an expired lease and its
re-grant, a cancelled run, a vault push, a restart that rebuilds the lease
and the same worker adopting it, and removal) and requires the same frames
and the same stored rows. A second transcript holds dispatch to the same
frames and rows under both values: two computers of different capacity, a
design turn holding the only slot of the computer that runs its harness,
runs granted oldest first past one the hub refuses (another computer holds
its unpushed commits) and one whose harness no computer offers, a full
computer skipped, and completions freeing slots. It also races a completion
against an expiry with `rust` and requires exactly one of them to win.

## The chat engine

Every chat (workstream, PM, breakout, canvas, design, Head of Product) is
read and written through one engine, `apps/api/src/domain/chat/engine.ts`,
with a handler per surface (`handlers/*`, `SupervisorService`). The end state
is that this server owns it whole and the TypeScript copy is deleted. It
moves in phases because half of what it does starts and stops turns, and the
turns belong to services that still run in the TypeScript API.

### What lives where

In the database, readable by either process:

| State | Table |
|---|---|
| Transcripts | `events` (`chat_surface`, `chat_id`, `turn_id`) |
| Turns | `chat_turns` (planning, breakout, canvas, design, supervisor), `runs` (workstream), `node_turns`; read together through the `chat_turns_all` view |
| Pending messages (queue and steer) | `chat_pending_messages` |
| Request-key idempotency of a send | `chat_requests` |
| The user's harness choice | `chat_harness_choices` |
| Cards a page projects | `planning_actions`, `note_refinement_sessions`, `planning_breakouts`, `design_reviews` and its versions, `agent_threads`/`agent_exchanges`, `pm_reports`, `approvals` |

In the TypeScript API's memory, and so the reason most of it has not moved:

- **The turns' slot accounting.** `PlanningService` and `DesignAgentService`
  count their leased turns per runtime (`ActiveTurns`), node turns and the
  supervisor agent likewise. Dispatch asks for those counts at the start of
  every pass (`dispatch-state`, "Dispatch" above). A turn's fence, renewal
  and expiry are SQL on `chat_turns` (`turn-store.ts`), but the counter that
  frees its slot is in memory. With both Rust switches dispatch counts the
  running rows of design, planning, breakout, canvas and supervisor turns
  itself, and `dispatch-state` leaves them out.
- **The turn sources.** `PlanningTurnSource`, `DesignTurnSource`, the node
  and supervisor sources build each grant (prompt parts, the context file,
  the account and its sealed credential, the harness session to resume), and
  take its events and completion. A completion calls back into the engine
  (`turnEnded`), which delivers the next pending message.
- **One delivery at a time per chat** (`ChatEngine.delivering`): a promise
  chain keyed by chat, so send order is delivery order.
- **The services a handler calls**: `PlanningService.message`, `cancel`,
  `applyAction`, `decideRefinement`; `CommandService.messageWorkstream`,
  `interruptWorkstreamRun`, `sendDesignMessageNow`, `approval.resolve`,
  `design.gate.decide`, `design.design.pick`; the voice fast path and voice
  tools; `AgentThreads` asking agents.

### Phases

1. **Reads and the writes that start nothing (done).** `GET
   /api/chat/:surface/:id` for the workstream and design chats, whose
   projection is the contracts' (`chat_entries_from_events` with
   `WorkstreamProjection`, `chat_entries_from_design_events`) over stored
   rows, the agent threads and the review; `chat.harness.select`;
   `chat.pending.update` (but a switch to steer) and `chat.pending.remove`.
   Each is a write and a `{ kind: "chat", surface, id }` hint in one
   transaction (`domain/chat.rs`, `routes/chat.rs`).
2. **The planning and supervisor reads (done).** Every chat page is Rust, and
   so are `GET /api/planning/conversations/:id` and `GET /api/supervisor`;
   the TypeScript route and every handler's `project` are gone. A planning,
   breakout or canvas page (`domain/planning.rs`) reads its transcript, then
   reconciles the project's delegations (`reconcile_delegations`: stale,
   started and duplicate worker-start proposals become `superseded`, each
   with its `action.superseded` row and a `planning` hint, every step
   committed on its own as the TypeScript service did), then reads the cards
   (actions, refinement sessions from `domain/note_refinement.rs`,
   breakouts, the latest turn). The transcript is read first because the
   TypeScript service read it concurrently with the reconcile, so what a read
   supersedes shows in its cards at once and in its transcript from the next
   read. A supervisor page (`domain/supervisor.rs`) appends the live
   escalations from every project's PM reports (`overview`). The TypeScript
   API keeps `PlanningService.detail` and `SupervisorService.overview` for
   the action and decision routes, the supervisor agent and voice, and runs
   `reconcileDelegations` before its own proposals and applies.
3. **The turn stores and their sources, surface by surface, with dispatch's
   accounting.** Design first (one source, no pending messages, no queue),
   then planning, breakout and canvas (pending messages, the PM's actions and
   agent threads), then the supervisor (done with both switches, below), node
   turns last (plugin handlers).
   Moving a source means the server builds its grants, takes its events and
   completions over the worker link, and counts its slots from `chat_turns`
   itself instead of asking `dispatch-state`. Workstream runs already have
   their lease table in Postgres; their grant and completion move with "Runs"
   (below). Design is Rust with both switches ("A design turn's
   lifecycle"): its grant, events, completion, fence, expiry, recovery, slot
   count, `chat.stop`, `chat.send`, every design command and collecting a
   grounding pack.
4. **The engine's writes for that surface**: `chat.send`, `chat.stop`,
   `chat.decide`, `chat.pending.deliver`, a steering `chat.pending.update`,
   the request-key claim (`chat_requests`), per-chat serialised delivery (a
   row lock or advisory lock on the chat instead of the promise chain) and
   `turnEnded`'s next delivery, then `resumePending` at boot.

What has to move together, per surface: its turn source (grant, events,
completion, expiry, cancel), its slot count in dispatch, its `stop` and
`enqueue`, and the delivery of its pending messages, because a completion
hands the chat to the next message in the same process that holds the turn.
`chat.send` cannot move for a surface before its source does: a send that
finds the chat free starts the turn directly, and a steer stops the running
one. The commands whose handler calls a TypeScript service
(`approval.resolve`, the design gate and pick, a planning action's apply)
move with that service, not with the engine.

### The commands, and what holds each back

| Command | State |
|---|---|
| `chat.harness.select` | Rust: a row and the chat hint |
| `chat.pending.update` | Rust for an edit or a switch to queue. Forwarded when `mode` is `steer` (`commands::runs_here`): it stops the running turn and delivers the message, both in-memory turns |
| `chat.pending.remove` | Rust: a row and the chat hint |
| `chat.pending.deliver` | Rust on a planning, breakout, canvas or workstream chat with both switches at `rust`. Otherwise TypeScript: delivering starts the next turn (`deliverNext` → the handler's `enqueue`) |
| `chat.send` | Rust on a design review with `AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust` (`design_commands::send_from_chat`), and on a planning, breakout, canvas or workstream chat with both. Otherwise TypeScript: it starts a turn (or queues and steers), runs the supervisor agent, and claims the request key around that |
| `chat.stop` | Rust on a design review with `AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust` (`design_agent::stop`), and on a planning, breakout, canvas or workstream chat with both. Otherwise TypeScript: it cancels the in-memory turn (`cancelPlanningRun`, `cancelTurn`, the supervisor agent) or runs `run.cancel` / the steering interrupt |
| `chat.decide` | Rust for every surface with `AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust` (`chat_engine::decide`): a planning widget applies, dismisses or decides through `planning_actions` and `planning_refinement`; an approval, a design gate and a design pick run `approval.resolve`, `design.gate.decide` and `design.design.pick`, still the TypeScript `CommandService`'s, over the hub's link (`call`). Otherwise TypeScript |

With `AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust`,
`chat.send`, `chat.stop`, `chat.pending.deliver` and a steering
`chat.pending.update` on a planning, breakout or canvas chat are Rust
(below), and so are `chat.send` and `chat.stop` on a design review ("A
design turn's lifecycle") and on a supervisor chat ("Supervisor and voice
turns in Rust"), and `chat.decide` on every surface.

### Planning, breakout and canvas turns in Rust

With both switches at `rust` this server runs those turns
(`domain/planning_turns.rs`, `domain/chat_engine.rs`); with either at
`typescript` nothing changes and `PlanningService` does it.

- **Dispatch** leases them itself when the round-robin reaches the
  `planning` source (`planning_turns::claim`, a port of `lease` and
  `canvasLease`): the account check, the credential for this runtime (a turn
  whose credential cannot travel here waits, `waiting` on the row), the claim
  on the `chat_turns` row, the harness session to resume
  (`planning-session.ts`), the memory selection, the project context and the
  turn brief (`domain/planning_context.rs`, a port of `readContext` and
  `planning-brief.ts`), the tool grants, billing and the broker capability,
  the project's MCPs and the canvas agent's forge checkout. A slot counts the
  runtime's `running` planning turns from their rows. The TypeScript hub is
  sent `leased`, `released` (with the chat's `surface`, so it tells the chat) and,
  for a stop, `freed`, as for design turns, only so its agent
  slots stay right, and its planning source grants, expires and recovers
  nothing (`useServerChatTurns`).
- **Lease messages** for those surfaces are fenced on the row
  (`turn_store::fence_turn`) and handled here (`planning_turns::handle`):
  events become the chat's rows (`agent_stream.rs`), and a completion ends the
  turn (`finish`), closes a breakout's settled refinement sessions, delivers
  the next pending message, continues an open breakout after an approval,
  answers an agent thread's question and wakes the asking chat, a PM's or
  the Head of Product's (`supervisor_turns::continue_with_replies`). Expiry
  and the recovery at boot run here too.
- **The engine's writes** (`chat_engine.rs`): the request-key claim in
  `chat_requests`, sending or queueing, steering (stopping the running turn
  with the steer's reason) and delivering the next message. One delivery at
  a time per chat is a session-level advisory lock on the chat
  (`hashtextextended('chat-delivery:<surface>:<id>', 0)`) held for the whole
  delivery; a crashed holder's connection releases it. `resumePending` runs at
  boot for these surfaces, and the TypeScript engine's skips them. Steering a
  planning turn needs no interrupt flag: it cancels the turn, which keeps
  nothing.
- **The PM's tools and the planning routes** (`domain/planning_tools.rs`,
  `planning_actions.rs`, `planning_refinement.rs`, `routes/planning.rs`):
  `POST /api/planning/tools` with every tool (`context` over
  `planning_context`, `plan`, `focus`, `note` through `pm_notes.rs` and the
  lexical router `note_routing.rs`, `memory` with `memory::assess`,
  `config`, `initiative`, `refine`, `ask`, `action`), applying and
  dismissing an action (`applyAction`: tickets, worker starts, workstreams,
  repositories, applications and MCPs, each through its command wherever it
  runs, `board_start::execute_command`; applications serialize in this
  process and the row's `applying` claim keeps the TypeScript copy from
  applying the same one), refinement sessions and breakouts, the decision
  routes, and the `messages` and `stop` aliases of `chat.send` and
  `chat.stop`. Asking (`agent_threads::ask`) starts a PM's answering turn
  here; a worker's follow-up run is `workstream_messages::message_workstream`
  with the thread on the message. A thread answers from a PM
  turn this server finishes, and from a worker's run when it ends
  (`agent_threads::run_ended`, below), which starts the asking chat's next
  turn here too.
- **A worker's answer** (`agent_threads::listen_for_run_ends`, a port of
  `AgentThreads.start` and `runEnded`): this server listens on both stream
  channels for a workstream run's end, whichever process wrote it. The run a
  question was started for (or the first run started after it was asked)
  answers it with its last agent message, or fails it with why the run
  ended; the asking PM's or Head of Product's next turn starts
  (`wake_asker`), and the worker's next waiting question is handed over as a
  follow-up run (`answerer_free`). The TypeScript agent threads stop
  listening, and with `AUTOPILOT_STREAM=typescript` the TypeScript API sends
  its own run ends to this server (`forwardRunEnds`).
- An invalid tool input answers with zod's issues, but a contract's nested
  issues keep only their code, path and message (`tool_input.rs`).

`tests/parity_planning_turns.rs` drives one scripted worker through a PM turn
under the TypeScript hub, the Rust hub with the TypeScript source, and the
Rust source and engine, and requires the same frames and rows: a
`chat.send` and its lease, the session, progress and answer events, a
message queued meanwhile, the completion and the queued message's lease, a
stale fence, a `chat.stop` and the stopped turn's stale completion.

### Supervisor and voice turns in Rust

The supervisor surface has two chats: the Head of Product's
(`head-of-product`) and the voice agent's (`voice`). With both switches at
`rust` this server runs their turns (`domain/supervisor_turns.rs`, with the
voice parts in `domain/voice.rs`); with either at `typescript` nothing
changes and `SupervisorService`/`SupervisorAgent` do it.

- **Sending** (`POST /api/supervisor/messages`, `POST /api/voice/messages`,
  and `chat.send` on a supervisor chat) goes through `chat_engine.rs`: the
  chat's harness choice, the request-key claim, a key already answered
  (`existing`: the turn or the `supervisor.receipt` it left), and a busy
  chat refused with 409 (the surface keeps no pending messages). Then
  `enqueue`: a voice message first goes through its fast tiers
  (`voice_tools::answer`, over `voice_fast.rs`: a spoken yes or no to a
  pending confirmation, Jev's choice of one offered action through
  `jev_routing::choose_voice_intent_with_jev`), which write the whole turn
  and answer `{ turnId }`, or say why the agent must answer. The agent's turn is
  then queued here on the composer's harness or the planning routing over
  the runtimes that offer `supervisorChat` (and `voiceChat` for voice),
  passing over accounts whose credential was refused; a voice turn records
  `voice.route`. With no agent available the answer is the sourced
  portfolio report, written at once with the user's message and a
  `supervisor.receipt`. A message with `projectId` (a reply to an
  escalation with `sourceSeq`) is routed to that project's PM instead
  (`delegate`, through the Rust planning engine under the key
  `supervisor:<requestKey>`) and records `supervisor.delegated`. A route's
  refusal keeps its status; any other failure is the 500 that asks for a
  retry with the same key (`sendDeliveryFailure`). The voice route checks
  the target a message is `about` here (`resolve_voice_target`).
- **Dispatch** leases them when the round-robin reaches the `supervisor`
  source (`supervisor_turns::claim`): the account (a turn's own, else the
  install's for the harness unless refused), the credential for this
  runtime (a turn whose credential cannot travel here waits), the claim
  with a tool token, billing and the broker capability, the portfolio as it
  is now (a turn queued for a project no longer visible fails), the replies
  to its questions marked read, and the conversation. The Head of Product's
  task carries the portfolio and conversation as JSON with the latest
  message as its prompt; the voice agent's carries `VOICE_OBJECTIVE` and its
  context (the message, what it is about, the views, the likely items the
  fast tiers matched). Both get the tool grants of `SUPERVISOR_CHAT_TOOLS`
  (contracts), served by the voice tool route. A slot counts the runtime's
  running supervisor rows; the TypeScript hub is sent `leased`, `released`
  and `freed` only for its agent slots, and its source grants, expires and
  recovers nothing (`useServerSupervisorTurns`), and `dispatch-state`
  leaves it out.
- **Lease messages** are fenced on the row: a voice turn's growing answer is
  stored as a draft (`final: false`) so speech can start, the agent's work
  as the chat's activity rows. A completion rechecks the projects the turn
  read, ends it, says its summary (a voice turn's with `via`, its tier and
  timings, or a refused credential's spoken failure), and starts the Head of
  Product's turn for a PM reply that arrived meanwhile.
- **Stop** (`POST /api/supervisor/stop`, `POST /api/voice/stop`, `chat.stop`)
  cancels the turn and tells the worker holding it. Expiry and the recovery
  at boot run here too.
- **Agent threads.** A PM's thread turn that answers the Head of Product's
  question (finished in `planning_turns.rs`) starts its next turn here
  directly; the `agent-wake` bridge message that asked the TypeScript API to
  is gone.
- **The voice tools** (`POST /api/voice/tools/:key`, `voice_tools.rs`, a
  port of `VoiceService.tool`), authorised by a running supervisor turn's
  token: `status`, `pending` (`voice::list_voice_pending`), `show`,
  `instruct_pm` (`supervisor_turns::delegate`), `ask_pm`
  (`agent_threads::ask`), `start_work` (the board's start), `stop_work`
  (`run.cancel`) and `decide` (`approval.resolve`, or applying or
  dismissing a PM's proposal through `planning_actions`), with the spoken
  confirmation gate kept on the issuing turn's `data.confirmations`.
  `GET /api/voice/turns` is answered here whatever the switches.

`tests/parity_supervisor_turns.rs` drives one scripted worker through the
TypeScript hub, the Rust hub with the TypeScript source and the Rust source,
and requires the same frames and rows: a Head of Product turn and its lease,
its activity, a busy refusal and a repeated key, the turn asking the PM
through its voice tool, the PM's thread turn answering and starting the Head
of Product's next turn, a stale fence, a voice turn with its draft and its
stop, and an instruction routed to the PM. Its `supervisor-routes` group
holds both chats' routes with no worker online (refusals, the sourced
answer, a repeated key, routing to a PM, a target that does not exist, the
stops) to the TypeScript handlers' recorded answers.

`tests/parity_voice_threads.rs` holds the voice tools (every refusal, each
tool, the confirmation gate), the fast tiers with Jev stubbed (a spoken yes
carrying out a confirmed stop, a no declining a confirmed decision, Jev's
choice with the request it was sent, an escalation) and `GET
/api/voice/turns` to the TypeScript `VoiceService`'s recorded answers
(`voice-tools`), and requires the same rows from a stopped run a PM's and
the Head of Product's questions wait on under each control plane.

`tests/parity_chat.rs` holds the reads (paging, an activity burst kept whole,
agent-thread lines and the answering run hidden, a queued run's reason, a
design review's record merged with its stream, the PM's cards, breakouts and
refinement sessions, the delegations a planning read supersedes with the rows,
events and stream messages that leaves, the planning detail, the supervisor
overview and its escalations, the refusals) and the three
commands (with their refusals, the rows they leave and the hint each sends
to `/api/stream`) to the TypeScript engine's recorded answers.

## The plugin host

Plugin code stays TypeScript or JavaScript; the GitHub, GitLab and Linear
integrations, the canvas, review, discovery, tech debt and CI nodes are
plugins and are not ported. What moves is the host: the code that starts
plugins, decides which are in effect, calls them and publishes what they
provide. When it has moved there is no TypeScript API process, only plugin
processes this server starts.

### The end state

```
autopilot-server (Rust) ── plugin_host ──┬─► built-in host (one Node process)
  decides what is in effect,             │     every built-in plugin's setup and
  publishes plugin_runtime,              │     handlers, with the trusted host
  runs plugin.* commands,                │
  calls forges, trackers, tools,         └─► one Node process per installed plugin
  workflow and turn handlers, routes          plugin-process.mjs, permission model,
                                              empty environment, its own storage
```

**One protocol for both.** Every plugin process is Node started with an IPC
channel on fd 3 (`NODE_CHANNEL_FD`, what `child_process.fork` sets up), so
it has `process.send` and frames each message as a line of JSON. This is the
protocol `plugin-process.mjs` already spoke to `isolated.ts`, unchanged:
`{ kind: "request", id, method, params }` either way, answered by
`{ kind: "response", id, result }` or `{ …, error }`, plus `{ kind: "log" }`.
The built-in host adds `{ kind: "ready" }` once its modules have loaded, and
`errorName`/`errorState` on an error, so a forge's
`RepositoryCatalogError` keeps its state (`no_connection`, …) across the
boundary. The Rust side is `plugin_host::process::PluginProcess`.

**Installed plugins** run exactly as before: `node --permission
--allow-fs-read=<plugin-process.mjs> --allow-fs-read=<folder>/*
plugin-process.mjs` (`--experimental-permission` on an older Node, refused
on one with neither), cwd the plugin's folder, an environment holding only
the channel's two variables, stdout dropped and stderr logged. What it asks
of the control plane (`storage.get/put/delete/list`, `turns.enqueue`) is
answered by this server (`plugin_host::storage`, `domain::node_turns`), bound
to the plugin's id; anything else is refused. Network access stays
unrestricted, as before. Fetching a source (`git` without our environment,
or a `path`) is `plugin_host::source`.

**Built-in plugins** are trusted: they import `apps/api` modules (the
database helpers, the tracker and forge types, `publishIntegrationViews`,
workflow dispatch) and get `TrustedHost.core` (the database and the event
store). They run in one Node process, `apps/api/src/plugins/host-process.ts`
started through tsx with this server's environment, the database's URL and
`DATA_DIR`. It runs each plugin's `setup` with the same `TrustedHost` the
API gave them (`setupTrustedPlugin`, shared with `PluginRuntime`), and its
event store announces what a plugin publishes on `autopilot_stream`, like a
Rust write, so clients and the remaining TypeScript consumers hear it. One
process rather than one per plugin because they share those modules and a
connection pool; a crash restarts all of them, which is what a crash of the
API did. The `apps/api` modules they import stay, as the built-in host's
library, until each is replaced by a host request (below).

**Capabilities, as requests to the built-in host.** Built-in drivers are
rich objects (`TrackerDriver`, `RepoProvider`), so the host calls them by
path rather than mirroring every method: `forge.call { forge, method, args }`
(`detect`, `repositories.owners`, `getChangeRequest`, `ci.runs`, …),
`tracker.call { provider, method, args, db?, notify? }` (`db: true` passes
the database as the first argument, as `syncProject` and `syncAll` take it;
`notify: true` puts a callback on the last, options, argument and answers
`{ result, notified }`), `tool { key, input, context }`, `workflow.event`,
`turns.result`, `integrations.publish { id?, provider? }`, `routes`. Installed plugins
keep their own narrower methods (`tool`, `tracker.list`, `workflow.event`,
`turns.result`). The built-in host asks back `tracker.list { key, … }` for an
installed plugin's tracker, which it holds as a `pluginTrackerDriver` proxy,
so code there that reads the tracker registry sees every tracker.

**Reloads.** `PluginHost::reload` is `PluginRuntime.reload`: list the
installed plugins, take those in effect (`active_plugins`), run `setup` for
each with a server half (built-in: `setup` on the built-in host; installed:
its own process, reused while version, folder and entry match), refuse a
plugin as a whole when its harness clashes or its registrations need a
permission its manifest does not ask for (`agents:extend`, `tasks:write`,
`worker:execute` with a `worker` entry), then swap everything in at once:
`activate` on the built-in host (the plugins that made it, in order, the
installed trackers' proxies and the harnesses in effect), the tool library
(`domain::tools::register_plugin_tools`), `plugin_runtime`
(`PluginsInEffect`, the same JSON the TypeScript runtime wrote) and each
connection's published view (`integrations.publish`, since that is tracker
code). A plugin turned off has its process stopped; one uninstalled also
loses its storage. One reload runs at a time.

**Crashes.** A call that is not answered in time (15 s for `setup`, 60 s for
a call, 120 s for the built-in host to start) kills the process; an exit
fails every call in flight with the reason (`The plugin's process stopped
(exit code 1)`). The next call starts it again: an installed plugin's
`setup` runs again first, and a built-in host that had stopped is brought
back by a reload. A plugin that fails to start is `failed` with its error in
`plugin_runtime`; the others are unaffected.

**Routes.** A built-in plugin's HTTP routes (the GitHub plugin's OAuth,
repository, bug report and release routes, `/api/canvas/*`, `/api/hooks/ci`)
are Fastify handlers and stay so. The built-in host serves them on a loopback
port of its own (`registerBuiltinPluginRoutes`, shared with the API's
runtime): every built-in plugin's routes, registered whether the plugin is
on or not and answering 404 while it is off. After each reload this server
asks it `routes`, which answers the port and every method and pattern it
registered, so the server names no plugin. A request this server has no
route for whose method and path one of them matches (`plugin_host::routes`)
is checked as the server's own routes are (the operator token, the public
paths, CORS) and forwarded there (`proxy::forward`), answering with
`x-autopilot-served-by: plugins`; a host that had stopped is started again
first. Everything else is still forwarded to the TypeScript API.

**What a plugin may reach.** Unchanged: an installed plugin reaches its
folder, its storage and the requests above; a built-in plugin reaches what
the built-in host process can (the database, the environment, the network).
Secrets reach a plugin only through what it already reads: a tracker
connection's config and the credentials stored for it are passed by the
caller, the forge reads its own environment and the app's connection.
Permissions are checked by the host at reload, and tool calls are checked
against the lease's grants by the route before the host is asked.

### What runs today

`AUTOPILOT_PLUGIN_HOST` says who hosts the plugins (the default stays
`typescript` until `rust` has run on the cluster; changing it needs a
restart):

| Value | Plugins |
|---|---|
| `typescript` (default) | The TypeScript API's `PluginRuntime`, exactly as before |
| `rust` | This server (`src/plugin_host`): it starts the built-in host and the installed plugins' processes, runs `plugin.install`, `enable`, `disable` and `uninstall`, publishes `plugin_runtime`, the tool library and the integrations' views, and answers `GET /api/providers` and `GET /api/forges/repository-owners` through the forges' `detect` and `repositories.owners`, the plugin tool route (`POST /api/agent/tools/call/:key`, `routes/plugin_tools.rs`) through `tool` on the owning process, and the change and CI reads (`routes/forge.rs`, below) It also runs the commands that call forge or tracker code to create and start work (`domain::hosted_commands`). It runs the project integrations (`project.integration.save`, `delete`, `sync` and `POST /api/projects/:id/integrations/:integrationId/sync`; below) and polls every tracker connection, serves the built-in plugins' routes through the built-in host (above), and renews a run's forge credential (`POST /api/agent/tools/forge-access`, `forge_workspace::forge_access_for_run`: the run token, then the owning forge's `gitEnv` sealed to the leased runtime's key) |

With `rust` the TypeScript API is started with `AUTOPILOT_PLUGIN_HOST=rust`
and keeps a copy of the runtime that publishes nothing (`publish: false`).
Its callers still use it in process: the run starts that stay TypeScript
(board starts, planning delegations, the MCP endpoint, follow-ups), the
change-request poller (with the TypeScript hub) and the CI watch, archiving
(closing a superseded change request), workflow handlers and node
turns, and the worker halves sent to workers. It no longer polls the trackers. After every reload this server
sends `{ kind: "plugins-changed" }` on the stream bridge, and the copy
reloads. Until the copy goes, both run the built-in plugins' `setup`, so the
built-in host is started with `CI_RESPONDER_POLL_MS=0` (one CI poller). A
TypeScript API this server did not start (`AUTOPILOT_LEGACY_API_URL`) always
gets `typescript`.

**An installed plugin runs once, in this server's process for it.** The copy
starts none of its own (`HostedPlugin`, `apps/api/src/plugins/hosted.ts`):
what each installed plugin in effect registered is published with every
reload as the `installed` row of `plugin_runtime` (written before
`plugins-changed`), and the copy's `tracker.list`, `workflow.event`,
`turns.result` and `tool` calls go to `POST /api/internal/plugin-host` on
this server's loopback address (`PluginHost::call_isolated`). That route is
outside operator auth and accepts only `x-autopilot-plugin-host`, a secret
this server hands its child with the address
(`AUTOPILOT_PLUGIN_HOST_TOKEN`, `AUTOPILOT_PLUGIN_HOST_URL`). The copy's
first reload runs before this server listens and reads the row the last run
left; the reload after this server's own one reads the current row.

**The change and CI reads** (`domain/change_sync.rs`,
`domain/repository_ci.rs`, `domain/repository_freshness.rs`) call the forge
through `forge.call` (`detect`, `getChangeRequest`, `ci.defaultTarget`,
`ci.runs`, `ci.commitRuns`, `ci.run`, `ci.head`). A forge's `CiError` keeps
its `failure` across the boundary as `errorState`. A changed change request
is appended as `change.observed` and a changed CI reading as `ci.observed`
through `store::append_workstream`; every attempt is recorded in
`repository_readings`; a reading newly red is passed to the CI plugin
(`ci.branchFailed` on the built-in host, `setBranchCiFailedListener`). The CI
store (what is held of commits, runs and change-request heads) is this
process's memory, as it was the TypeScript API's; the TypeScript copy keeps
its own for the CI watch, so a `PUT …/ci-source` clears only this one. The
recording is awaited before the answer (TypeScript recorded the CI reading
after answering).

`tests/parity_plugins.rs` starts the real built-in plugins under each value
(GitLab pointed at a local stub with `GITLAB_HOST`, GitHub without a
credential, failing `gh` and `glab` first on the `PATH`), installs the
example Hello plugin from its folder, and requires the same answers, the
same `plugin_runtime` after each change and the same tool library rows,
recorded from the TypeScript runtime (`tests/fixtures/parity/plugins.json`).
`tests/parity_forge.rs` does the same for the plugin tool route (`plugin-tools`:
an installed Hello plugin's tools called with a run's and a PM turn's token,
every refusal, the storage they leave, and Hello running in exactly one
process) and the change and CI reads (`forge`: GitLab's merge request and
pipelines stubbed, with the events and readings each read leaves).

#### Environments

With `rust` a project's environment ledger (`GET /api/projects/:id/environments`)
and `environment.declare`, `detect` and `release` run here
(`domain/environments.rs`, `domain/environment_detection.rs`); with
`typescript` they are forwarded. Detection asks the repository's forge for
its signals (`forge.call deployments.signals`: branches, environments,
deployment records, tags, releases, workflow files, root config files) and
reads the workflow files line by line as before (no YAML dependency). The
state of each environment is read through its release flow:
`deployments.deployments`, `ci.runs`, `deployments.tags` or
`deployments.branchHead`, each given up on after 12 s. A forge reports
whether it reads deployments in its descriptor (`deployments`). When each
repository was last detected (10 minutes, retried at once after a failure)
and each environment's last reading (a minute) are this process's memory,
as they were the `EnvironmentService`'s. The release executor is the
unconfigured one, the only one there is: a release that passes its guard is
recorded and refused. A declare sends `board`.

`tests/parity_environments.rs` runs the real GitHub plugin against a stub of
GitHub's API (`AUTOPILOT_GITHUB_API_URL`) serving a temporary repository's
workflow files, under each value: ledger reads with the inventory they seed
and the forge reads each made (so the throttling is held), several
repositories with one failing, forced detection, every declare refusal and
release flow, the candidate's blockers, blocked and refused releases, with
the rows each leaves (`tests/fixtures/parity/environments.json`).

#### Creating projects and starting work

With `rust` these commands run here; with `typescript` they are forwarded:

- **`project.create`, `project.addRepository`** (`domain/project_repositories.rs`):
  which forge owns a remote is the host's (`PluginHost::provider_for_remote`,
  over the forges' `remoteHostsContaining`); a remote on no forge, or a
  source path, is cloned into its mirror here under the mirror lock
  ("Mirror writes"), a forge's repository only once a workstream needs it,
  as before.
- **`forge.repository.create`**: `forge.call repositories.create` on the
  forge, then `sealedForgeAccess` (`PluginHost::sealed_forge_access`: the
  forge's `gitEnv` sealed to the device's key with the contracts'
  `seal_forge_git_access`). The built-in host now reports whether a forge has
  a repository catalog (`repositories` in its descriptor).
- **`task.create`, `task.retry`** (`domain/tasks.rs`): the whole routing path
  moved: the routing policy (`routing::resolve_policy_route`), the fresh
  workstream turn of the harness resolver with its fallback order,
  `resolveHarnessAccount` and `checkHarnessAccess`
  (`domain/harness_resolver.rs`), Jev's model choice
  (`jev_routing::choose_model_with_jev`), the ticket's and the project's
  worker choice (`task_worker.rs`), attachments, the application's
  repository (`applications.rs`), the execution approval, and on a retry the
  parked, paused and superseded runs. A ticket's work link and images come
  from its tracker: `tracker.call workLink`, and `ticketImages` with the
  built-in host's database first (`tracker.call` with `db: true`). The run is
  left `queued`; dispatch leases it and the grant prepares the repository.

The TypeScript cases stay for their in-process callers until those move.

`tests/parity_start.rs` runs the real built-in plugins without a forge
credential and Jev as a local stub, under each value: refusals, local and
forge repositories, a clone that fails, checkouts, every routing source
(fallback, explicit, the ticket's choice, an allowed-harnesses project, Jev,
a policy), approvals, attachments, a GitHub issue's branch, and retries of a
failed, a gated, a paused, a parked and a re-routed run, with the rows and
events each leaves (`tests/fixtures/parity/start_projects.json`,
`start_tasks.json`).

#### Workflow dispatch

With `rust`, a workflow event this server raises is delivered here
(`domain/workflow_dispatch.rs`, a port of `deliverWorkflowEvent`): the
project's stored workflow, the contracts' `route_workflow_event` (each
delivery carries its `from` and `to` nodes, as the TypeScript one does), then
for each delivery

1. the built-in Design and Canvas containers' `design.requested` handler,
   `design_tickets::ensure_design_ticket` (`ensureDesignTicket`), on the
   caller's transaction when it has one, so a refinement that asks for a
   design ticket rolls back with it;
2. every plugin handler subscribed to that container and event, through
   `PluginHost::workflow_event`: a built-in plugin's on the built-in host
   (`workflow.event` with the plugin's id, answering once per handler), an
   installed plugin's in its own process. The host keeps each plugin's
   `(container, event)` bindings from its `setup`.

A plugin handler that emits an event (discovery's verdict, review, the CI
responder) calls `deliverWorkflowEvent` in the built-in host as before; there
it asks this server (`workflow.deliver`, `setWorkflowDelivery` in
`workflow-dispatch.ts`), so nested events reach the built-in handlers too.
`discovery_gate` is the port of `discoveryGate`, for the board's start.

These commands run here with `rust` (`domain/board_commands.rs`):
`projectTask.create` (a Needs-design ticket asks the workflow for its design
ticket and is removed again when that is refused), `projectTask.reenableDesign`
and `projectNote.refineCreate` and `refineUpdate`.
`tests/parity_workflow.rs` holds them, with the tickets, design tickets,
reviews and note links each leaves, to the TypeScript commands' answers
under each value (`tests/fixtures/parity/workflow_board.json`), including a
workflow that routes `design.requested` to both Canvas and a Design node with
its own breadth.

#### The board's starts and node turns

With `AUTOPILOT_PLUGIN_HOST=rust` **and** `AUTOPILOT_WORKER_HUB=rust` (the
start counts the connected computers' slots, which only the Rust hub holds;
with either switch at `typescript` these are forwarded and nothing changes):

- **The start** (`domain/board_start.rs`, a port of `autoStartProjectTaskNow`,
  `startProjectTask`, `recordProjectTaskStart` and `capacityRefusal`): the
  active-work guard, `ticket.ready` at the workflow's entry and
  `discovery_gate`, the design and discovery blocks
  (`project_task_start.rs`), the agent slots (`dispatch::capacity_refusal`:
  each leasing connection's `leases` rows, node turns and the
  `dispatch-state` turns, plus the queued runs and chat turns its harnesses
  run), the tracker's automatic-start setting and claim (`tracker.forTask`,
  then `tracker.call` `parseConfig`, `autoStart` and `claim` with `db` and
  `notify`), `tasks::create_task`, the `project_task.started` event and the
  card's last start. Starts run one at a time. A design ticket's start
  queues its turn here (`design_commands::start_design_ticket`).
- **The commands** (`hosted_commands::BOARD_START_COMMANDS`):
  `projectTask.update` (with `ensure_design_ticket` and
  `clear_design_ticket` on a design ticket's edits) and `reorder`
  (`project_tasks::merge_column_order`) in `board_commands.rs`;
  `decideDiscovery` and `chooseDiscoveryOption` in
  `discovery_decisions.rs`, with the contracts' `discovery_choice` and
  `discovery_choice_problem`.
- **The built-in handlers** beside Design's in `workflow_dispatch`:
  Engineering's `ticket.ready` (a package discovery judged ready, or a red
  default branch opening a ticket and releasing its approval) and Planning's
  `work.state_changed` (a split creates the packages; a block asks the user
  through the planning service).
- **The CI responder** in the built-in host reaches the server for its
  commands and starts (`commands.execute`, `tasks.start`; `board_start::execute_command`
  runs a command here when it is ported, else in the TypeScript API).
- **Calls back into the TypeScript API** go over the hub's link as `call`
  (`CommandService.serverCall`): `command` for a command this server does not
  run (`board_start::typescript_command`). A blocked verdict asks the user for what its
  blockers name here (`discovery_requests.rs`, a port of `requestForTicket`
  with the planning service's flows: the configuration request and the
  add-repository proposal). Archiving the discovery workstream after a decision is
  `workstream_lifecycle::archive`, and a run's repository switch or
  investigation hand-off (`run_completion.rs`) starts its ticket through this
  start; the `start-project-task` link request is gone.
- **Node turns** are this server's (`domain/node_turns.rs`): dispatch selects
  the oldest queued `node_turns` row a plugin in effect handles
  (`PluginHost::handles_turns`) and counts running ones against the slot;
  the server leases it (`node_turns::claim_turn`, a port of `claimTurn`: the
  account through `check_harness_access`, the credential for this runtime or
  the turn's `waiting` reason, the claim, the billing and broker capability
  through `credential_broker::bill_turn` on its `node_turns` row, the chat
  with the plugin's instructions, the harness session to resume, the
  project's MCPs and the scratch workspace) and tells the TypeScript hub
  `leased` so its agent slots stay right; the server fences
  node lease messages, renews on a heartbeat, keeps a `session.started`,
  finishes the turn and hands its result to the plugin (`turns.result` on
  the plugin host), expires lapsed turns and ends interrupted ones at boot.
  It sends `released` with no workstream so the TypeScript hub frees the
  slot it counted. The TypeScript source owns nothing then
  (`useServerNodeTurns`).

`tests/parity_workflow.rs` (`workflow_starts`) holds the drops, edits and
discovery decisions, with every refusal and the tickets, workstreams, runs,
approvals and start events each leaves, to the TypeScript answers.
`tests/parity_runs.rs` (`a_node_turn_is_the_same_whichever_side_runs_it`)
drives a node turn through each hub: its lease, renewal, session, a stale
fence, a failed completion the discovery plugin records on the ticket, and an
expiry.

Engineering's `ci.failed` handler is Rust with both switches too
(`domain/ci_responder.rs`, a port of `handleBranchFailed` with
`branchFixMessage` and `redactSecrets`): the CI responder in the built-in
host delivers `ci.failed` through `workflow.deliver`, and the engineer is
told in its workstream (`workstream.message`, "Messages to a workstream").
Still TypeScript: the
starts that run in process there (planning's delegations and access grants,
the MCP endpoint, voice). Cancelling a node turn (`NodeTurnSource.cancel`)
has no caller: no chat surface names a node turn, so nothing reaches it.

The lease grant is built here with `AUTOPILOT_PLUGIN_HOST=rust` and the Rust
hub ("A workstream run's lifecycle with the plugin host"); the run's events
and its completion too (`run_completion.rs`, whose repository switch and
investigation hand-off start the ticket through `board_start`). Preparing a
`mirror` workstream's repository is still asked of the TypeScript API over
the link.

**Project integrations with `rust`** (`plugin_host/integrations.rs`,
`domain/project_integrations.rs`, `domain/integration_sync.rs`). Saving
checks the provider is a tracker in effect and runs its `parseConfig`
through `tracker.call`, writes the row (merging the config, as
`mergeIntegrationConfig`) and publishes that row's view before answering
with it. Deleting writes the row only. A sync dispatches the project's
connections by provider (`syncProject` with `db` and `notify`), and the
poll (`AUTOPILOT_TRACKER_SYNC_MS`, else `AUTOPILOT_LINEAR_SYNC_MS`, 15 s by
default, 0 off) runs each tracker's `syncAll`, then sends `board` once when
any connection synced. The trackers write their rows, statuses and published
views themselves, in the built-in host. Each command sends the `projects`
and `board` hints TypeScript sent.

`tests/parity_integrations.rs` holds the integrations under both values to
the TypeScript answers: saves and their refusals (an unknown provider, the
tracker's own config error, a name already taken), the rows and published
views, syncs against a stub GitHub API (the real GitHub Issues tracker
through its `apiBaseUrl`) with the requests it received, a refused
credential, the sync route, deletes, a built-in plugin's routes on, off and
on again (and, with `rust`, `x-autopilot-served-by: plugins` and the
operator check), and the forge credential renewal's refusals. Its
`mcp-oauth` group holds the OAuth MCP sign-in (below) to the same.

### What is left, in order

1. **The plugin tool route**: done (above).
2. **The forge and CI reads**: done: the change and CI reads (above), the
   environments ("Environments", below), the pull-request agent tools ("The
   pull-request agent tools") and the diffs that need the forge plugin (a
   `forge` workstream's `compare`, a linked change request's
   `changeRequestDiff`, `domain/diffs.rs`).
3. **Project integrations and sync** (done, above).
4. **Built-in routes** (done, above). `project.update` is Rust with both
   switches (`project_repositories::update_project`): turning on tool
   auto-approval releases the project's waiting tool calls through
   `approval_resolution`.
5. **Done**: `task.create`, `task.retry`, `project.create`,
   `addRepository`, `forge.repository.create` ("Creating projects and
   starting work", above), and the pull-request agent tools. Left: the
   run grant with the TypeScript hub, which can use
   `PluginHost::sealed_forge_access` once it moves.
6. **Workflow handlers and node turns**: delivery, the Design, Engineering
   and Planning handlers, the board's start and node turns are Rust with both
   switches ("The board's starts and node turns"), and so are the node turn
   grant and Engineering's `ci.failed`. Left: the in-process TypeScript
   starts.
7. **The worker halves** (done): with `rust` an installed harness
   plugin's folder is packaged here at each reload
   (`source::read_plugin_files`, `readPluginFiles`) and sent to every
   approved worker (`WorkerHub::set_worker_plugins`), and with its `hello`.
8. **Then the copy goes**: `PluginRuntime`, `isolated.ts` and the switch are
   deleted, the built-in host gets `CI_RESPONDER_POLL_MS` back, and
   `plugin-process.mjs` and `host-process.ts` move out of `apps/api` with the
   `apps/api` modules the built-in plugins import (`db`, the provider and
   tracker types, `project-integrations`, `workflow-dispatch`), or each
   import is replaced by a host request.

Not covered yet: harnesses defined by an installed plugin are passed to the
built-in host but the Rust harness registry still reads built-in plugins only
(`plugins::harnesses_in_effect`); the `runtimes` capability (`CaptureRuntimes`,
the worker hub) is absent in the built-in host, as in tests, so a canvas or
discovery playbook command that runs on a worker needs the TypeScript copy
until the hub moves.

## Running without the TypeScript API

`AUTOPILOT_LEGACY=off` starts this server with no TypeScript API at all: no
child is spawned (`legacy.rs`), the three switches are `rust` whatever they
say, and a request this server would forward is answered `501` with
`{ ok: false, error: "<METHOD> <path> is served by the TypeScript API, …" }`
and logged as `[server] 501 <METHOD> <path>`, so what still needs the
TypeScript API can be listed from a run. The same goes for the requests this
server sends it itself (`proxy::ask`). The worker
hub has no link (`WorkerHub::run_unlinked`): hellos are admitted at once with
`heartbeatMs` 5000 and this server's own workspace probe (`DATA_DIR/install-id`),
so a computer shows whether it shares this disk; a `call` over the link fails with "the TypeScript API is not
linked". A fresh install is seeded with the demo project, its repository and
mirror, and the local runtime (`domain/seed.rs`, from the contracts'
`seed-project.json`, which the TypeScript seed reads too). A data
directory with an unmoved WebAssembly database, or a database with an
older build's chat tables, is refused at start ("The database", above). It is for finding what is left, not for running an install.

`AUTOPILOT_LEGACY=off cargo nextest run -p autopilot-server` runs the
suite this way. Checks of the TypeScript side itself (a command sent
straight to it, its stream listener, its restart, its git endpoint) are
skipped there (`support::typescript_runs`). A test that compares a
scenario run with the TypeScript side against the Rust side reads the
TypeScript run from its recording ("Live transcripts", below), so in this
mode too the server is held to what TypeScript did.

## Status

| Group | State |
|---|---|
| Health, auth session/login/logout | Rust |
| Routing (`/api/routing/*`, 11 routes) | Rust, held to recorded answers (`tests/parity.rs`) |
| Built-in harness plugins in effect (registry) | Rust (`src/plugins.rs`), read from the same `plugins/*/definition.json` as the worker |
| Tools (`/api/tools*`, 8 routes) | Rust, held to recorded answers |
| MCP settings (`GET /api/mcp`, clients, grants, calls; 8 routes) | Rust, held to recorded answers. `POST /api/mcp`, the protocol (`domain/mcp.rs`, every tool, `propose_work` through `planning_actions::propose_external_work` and `create_project` through `project.create`), is Rust with `AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust` and TypeScript otherwise, held to recorded answers with the audit rows and proposals it leaves (`tests/parity_mcp_protocol.rs`). The tool definitions are the contracts' `MCP_TOOLS` |
| References (`GET /api/references`) | Rust, `tests/references.rs` |
| Project workflow (`GET`/`PUT /api/projects/:id/workflow`) | Rust only, new here (no TypeScript handler); `tests/project_workflow.rs`. Stored at `projects.configuration.workflow`; `project.update` keeps it (`keepProjectWorkflow`) |
| Workstream stages (`GET /api/workstreams/:id/stages`) | Rust only, new here (no TypeScript handler); `tests/stages.rs`. Discovery, the runs and Review, read from `project_tasks.discovery`, `runs` and `node_turns` (`domain/stages.rs`). A control plane running the TypeScript API alone (`AUTOPILOT_API=typescript`) answers 404 and the Stages tab says so |
| Memory reads and sharing (search, detail, index state, candidates, run contexts; 7 routes) | Rust, held to recorded answers |
| `GET /api/settings`, and saving them (`PUT`/`POST`) | Rust, held to recorded answers |
| `POST /api/commands` | Rust owns the route and runs the ported command types (`domain::commands::PORTED`): `app.settings.update`, `app.update`, `device.register`, `layout.save`, `layout.reset`, the note lifecycle (`projectNote.create`, `update`, `shape`, `archive`, `restore`, `transfer`), `projectTask.skipDesign`, `ignore`, `worker`, `assign`, `delete`, the capture tray (`note.capture`, `resolve`, `retry`, `ack`), harness profiles (`harness.profile.create`, `import`, `update`, `delete`), `project.application.save`, `project.routing.save`, project MCPs (`project.mcp.save`, `remove`, `credential`, `oauth.disconnect`) configuration values (`config.value.save`, `revoke`), `workstream.unarchive`, `design.count.set`, `design.direction.decide`, the vault writes (`harness.vault.save`, `rewrap`, `rotate`, `harness.credential.save`, `project.vault.file.save`, `remove`), `initiative.edit`, `projectNote.promote`, `project.assignRepository`, `removeRepository`, `repository.linkCheckout`, `run.cancel` and `run.message`. With `AUTOPILOT_WORKER_HUB=rust` also `sandbox.install`, `harness.install` and `harness.models.refresh` (`domain::runtime_commands`), and with both switches `workstream.forkTranscript` (`domain::fork_transcript`, also the PM's `fork_workstream`); under the all-rust configuration only `workstream.verify` is still forwarded. Every other type is forwarded to the TypeScript API byte for byte, with its idempotency key |
| Memory corrections and index rebuilds | Rust, held to recorded answers, including the chat events they write. A correction's chat row and planning hint reach open clients through the stream bridge |
| Project notes (`GET /api/projects/:id/notes`, `…/notes/:noteId`; `projectNote.create`, `update`, `shape`, `archive`, `restore`, `transfer`, `promote`) | Rust, held to recorded answers (promotion in `tests/parity_commands.rs`); the `notes`, `note-captures` and `board` hints reach open clients through the stream bridge. Refinement (`projectNote.refineCreate`, `refineUpdate`) is Rust with `AUTOPILOT_PLUGIN_HOST=rust` ("Workflow dispatch"). Capture is Rust (below). Still TypeScript: the read model the MCP endpoint uses with the TypeScript hub |
| Capture tray (`GET /api/note-captures`, `…/:id`; `note.capture`, `note.capture.resolve`, `note.capture.retry`, `note.capture.ack`) | Rust only (`domain/note_capture.rs` over the lexical router `note_routing.rs`), held to recorded answers with the captures and notes each leaves (`tests/parity_last_commands.rs`). A capture is answered `pending` and routed in a task of its own; each change is announced as a `note-capture` pointer in its transaction, which the TypeScript stream bridge republishes whole (`publishStoredCapture`). Pending captures resume routing at boot |
| Skipping a ticket's design gate (`projectTask.skipDesign`) | Rust, held to recorded answers; the `board` and `projects` hints reach open clients through the stream bridge |
| The board (`GET /api/project-tasks`, `…/:id`) and the ticket commands that only write the row (`projectTask.ignore`, `worker`, `assign`, `delete`, each answering with the ticket's card) | Rust, held to recorded answers (`tests/parity_board.rs`), including the legacy design reviews a read moves into tickets first (`design_tickets::ensure_legacy_design_reviews_migrated`) and the rows a delete leaves. Delivery is the contracts' `project_task_delivery` over `plugin_runtime` and `project_integrations.published`; a ticket's worker is checked by the workstream override path of the harness resolver (`domain/harness_resolver.rs`). The `board` and `notes` hints reach open clients through the stream bridge. The TypeScript API keeps `listProjectTaskViews`/`getProjectTaskView` for the commands that answer with a ticket, planning, the MCP endpoint, voice and the run start, and its whole resolver for run starts and chat turns. `projectTask.create` and `reenableDesign` are Rust with `AUTOPILOT_PLUGIN_HOST=rust` ("Workflow dispatch"). `update`, `reorder`, `decideDiscovery` and `chooseDiscoveryOption` are Rust with `AUTOPILOT_PLUGIN_HOST=rust` and `AUTOPILOT_WORKER_HUB=rust` ("The board's starts and node turns", `tests/parity_workflow.rs`), TypeScript otherwise. The discovery plugin's code stays a plugin: with both switches its `ticket.ready` handler runs in the built-in host, its node turn is dispatched, fenced and finished here, and its verdict comes back through `workflow.deliver` |
| Initiatives (`initiative.edit`) | Rust (`domain/initiatives.rs`), held to recorded answers (`tests/parity_commands.rs`) with the events each change records; every piece of evidence is checked against the stored runs, pull requests, CI readings, worker reports and tickets. The `planning` hint reaches open clients through the stream bridge. The TypeScript API keeps its copy of the rules and the read model for the PM's `initiative` tool and the planning context |
| Environments (`GET /api/projects/:id/environments`, `environment.declare`, `detect`, `release`) | Rust through the plugin host with `AUTOPILOT_PLUGIN_HOST=rust` ("Environments", above), held to recorded answers (`tests/parity_environments.rs`); TypeScript with `typescript` |
| Client devices (`GET /api/client-devices`, approve, reject, remove; `device.register`) | Rust, held to recorded answers, including the audit entries and the wrapped vault keys a refusal deletes. Runtimes and devices share one decision path (`domain/approvals.rs`) |
| Usage (`GET /api/usage`) | Rust, held to recorded answers. A duration derived from a run's timestamps keeps its milliseconds (TypeScript dropped them) |
| Runtimes (`GET /api/runtimes`, approve, reject, remove, limit) | Rust, held to recorded answers; the worker hub is told directly when this server holds the sockets, and through the stream bridge (`runtime-control`, above) for the TypeScript hub and the limit |
| Settings › Access (`GET /api/investigations`; target reach and revoke; rules add, reach and revoke; mode) | Rust, held to recorded answers with their audit entries. A computer's `online` reads `runtimes.status`, which the hub keeps in step with its connections. The agent's investigation tool and the watches a run holds open are Rust with `AUTOPILOT_WORKER_HUB=rust` ("The worker hub"; `tests/parity_investigations.rs`) and TypeScript otherwise, but `status`, which is Rust under both |
| Accounts and the vault (`GET /api/accounts`, `/api/vault`, `/api/vault/settings`, `/api/vault/rotation`, `/api/projects/:id/vault`) and the vault writes (`harness.vault.save`, `rewrap`, `rotate`, `harness.credential.save`, `project.vault.file.save`, `remove`) | Rust, held to recorded answers (the writes in `tests/parity_commands.rs`, with the rows and ledger entries each leaves). A vault or credential write pushes the vault to connected workers: directly when this server holds the sockets, and through the stream bridge's `push-vault` for the TypeScript hub. The TypeScript API keeps its writers for its in-process callers |
| Credential broker (`GET /api/broker/settings`; `POST /api/broker/vault-key`, `…/accounts`, `…/accounts/:id/reconnect`, `revoke`, `billing-evidence`) | Rust, held to recorded answers with their audit entries. A connect, reconnect or revoke pushes the vault to connected workers (directly, or through the stream bridge's `push-vault` to the TypeScript hub). `POST /api/broker/mint` is Rust too (`domain/credential_broker/mint.rs`, `tests/parity_leftovers.rs` with the vendor's endpoint stubbed): the capability against its lease, chat turn or node turn, the runtime's approval and the account generation; the cache; the vendor refresh under the durable refresh lease (`broker_refresh_leases`, one owner id per process), with the `in_flight` attempt that turns a crash into a reconnect. `mintUsageToken` (a worker's `broker.token`) is Rust with `AUTOPILOT_WORKER_HUB=rust` (`mint_usage_token`, over the same path). Still TypeScript: billing resolution for grants with the TypeScript hub, and `mintUsageToken` with the TypeScript hub, which keeps its copy of the refresh path; the refresh lease keeps the two processes from spending one lineage at once |
| Harnesses (`GET /api/harnesses`; `harness.profile.create`, `import`, `update`, `delete`) | Rust, held to recorded answers (`import`, which snapshots a config folder on this machine, in `tests/parity_last_commands.rs`). The TypeScript API keeps its own `listHarnessViews` and profile reader for planning, run pausing and choosing an account. Installing a harness or OpenShell and refreshing model lists are Rust with `AUTOPILOT_WORKER_HUB=rust` ("The worker hub") |
| Design capabilities (`GET /api/design/capabilities`) | Rust, held to recorded answers. The TypeScript API keeps `loadDesignCapabilities` for starting and running reviews |
| Design reviews (`GET /api/design/reviews`, `…/:id`; `design.count.set`, `design.direction.decide`) | Rust, held to recorded answers (`tests/parity_design.rs`). Each read first runs the legacy design-review migration (`design_tickets::ensure_legacy_design_reviews_migrated`). The TypeScript API keeps `loadDesignReviewView` for the commands that still run there and the design chat. Design turns (grant, events, completion, expiry, slots, `chat.stop`, `chat.send`) and the commands that run stages (`design.ticket.start`, `design.review.start`, `design.stage.run`, `design.prototype.run`, `design.message.send`, `design.design.pick`, `design.gate.decide`) are Rust with both switches ("A design turn's lifecycle", `tests/parity_design_turns.rs`, `tests/parity_design_runs.rs`); TypeScript otherwise. With both switches the grounding pack is collected here too ("A design turn's lifecycle"; `tests/parity_grounding_verify.rs` captures one through a scripted worker under each configuration) |
| Workstream events (`GET /api/workstreams/:id/events`) | Rust, held to recorded answers |
| Workstream reads (`GET /api/workstreams`, `…/:id`), attachments (`GET /api/attachments/:id`) and the stored debug reads (`GET /api/debug/leases`, `…/runs/:id`, `…/projection/:id`) | Rust, held to recorded answers (`tests/parity_workstreams.rs`). The TypeScript API keeps `listWorkstreamViews`/`loadWorkstreamView` for the snapshot, planning, the supervisor and voice. `…/task-snapshot` is Rust too (`tests/parity_board.rs`); capturing a snapshot stays with the run start. The watching bar (`…/investigations/watches`, `POST /api/investigations/watches/:id/stop`) is Rust with `AUTOPILOT_WORKER_HUB=rust` and forwarded otherwise: a watch is an entry in the memory of whichever process holds the workers' sockets, with the request it sent and the output lines that arrived ("The worker hub"). `GET /api/debug/memory` (the TypeScript process's Node heap and its event-bus listeners) was removed: nothing read it, and it described only the child process |
| Importing from Conductor (`GET /api/import/conductor`, `project.importConductor`, `project.syncConductor`, and the sync at start) | Rust only (`domain/conductor.rs`, `routes/conductor.rs`). Conductor's SQLite catalog is read with `rusqlite` (bundled SQLite), read-only and with `immutable=1` when its journal cannot be shared; the columns are discovered as before. The sync that adopts each open workspace with its history, chat and images (`store::append_workstream_at`, which keeps each message's time, and the attachments module) runs when this server starts, after the TypeScript API applied the schema; the TypeScript API no longer runs it. `tests/parity_conductor.rs` builds a catalog with the columns the reader looks for and holds the status, both commands, their refusals and skips, and the sync at a restart to the TypeScript answers, with the rows each leaves |
| Appending workstream events with their projection (`domain::store::append_workstream`, `domain/projector.rs`) | Rust, under the same advisory lock as the TypeScript `EventStore`; `tests/parity_workstream_events.rs` holds every projected row to what TypeScript folds from the same events. The rows and the refreshed workstream reach open clients through the stream bridge. The TypeScript API keeps its projector for its own appends and the rebuild at boot |
| Restoring an archived workstream (`POST /api/workstreams/:id/unarchive`, `workstream.unarchive`) | Rust, held to recorded answers with the event and projection it leaves. Archiving stays TypeScript: it cancels the runs (the worker hub), releases the checkouts and closes the change request on the forge |
| Project applications, routing and tab order (`project.application.save`, `project.routing.save`, `project.reorder`), moving, removing and locating a repository (`project.assignRepository`, `removeRepository`, `repository.linkCheckout`) | Rust, held to recorded answers (the repository commands in `tests/parity_commands.rs`); the `projects` hint reaches open clients through the stream bridge. `project.create` and `addRepository` are Rust with `AUTOPILOT_PLUGIN_HOST=rust` (`tests/parity_start.rs`). `project.update` is Rust with `AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust` (turning on tool auto-approval releases the waiting tool calls; `tests/parity_last_paths.rs`), TypeScript otherwise. `project.integration.save`, `delete` and `sync`: Rust with `AUTOPILOT_PLUGIN_HOST=rust` ("The plugin host"), TypeScript with `typescript` |
| Projects (`GET /api/projects`, `GET /api/projects/:id`, `GET /api/projects/:id/integrations`) | Rust, held to recorded answers (`tests/parity_projects.rs`). Forges and trackers come from `plugin_runtime`, each connection's view from `project_integrations.published`. The TypeScript API keeps `listProjectViews` for the commands that answer with a project, planning, the MCP endpoint and the snapshot. `GET /api/providers` and `GET /api/forges/repository-owners`, which probe each forge's credentials over the network: Rust through the plugin host with `AUTOPILOT_PLUGIN_HOST=rust`, held to recorded answers (`tests/parity_plugins.rs`); TypeScript with `typescript` |
| The snapshot (`GET /api/snapshot`) and the workspace (`GET /api/workspace`) | Rust, held to recorded answers (`tests/parity_reads.rs`). Each plugin's server status and what it provides come from `plugin_runtime` (`PluginsInEffect.plugins`). The TypeScript API keeps `loadSnapshot` for opening `/api/stream` with `AUTOPILOT_STREAM=typescript` |
| `GET /api/version`, `GET /api/updates`, `app.update` | Rust (`domain/app_update.rs`), held to recorded answers against a throwaway checkout and its remote (`tests/parity_leftovers.rs`). The version is this process's: the commit of the checkout it runs in (its working directory) when it started, else `AUTOPILOT_COMMIT` (the image's, read at run time or compiled in), its branch and start time. An update pulls `origin/main` into that checkout, runs `pnpm install` when the lockfile changed and writes `DATA_DIR/restart.request`, on which `scripts/dev.mjs` rebuilds and restarts the server; the update poll applies it itself when automatic updates are on and no run is active. The TypeScript API keeps `countActiveRuns`/`activeRunRefusal` for the app-bundle route and its own start commit for design grounding with the TypeScript plugin host; with `rust` a grounding pack compares its commit with this process's |
| Chat pages (`GET /api/chat/:surface/:id`), `GET /api/planning/conversations/:id`, `chat.harness.select`, `chat.pending.update`, `chat.pending.remove` | Rust for every page and the three commands (but a steering update), held to recorded answers with their `/api/stream` hints and the delegations a planning read supersedes (`tests/parity_chat.rs`; "The chat engine", above). Still TypeScript: `chat.send`, `stop`, `decide`, `pending.deliver` (they start or stop turns), and the other planning routes (breakouts, refinement sessions, actions, messages: they start turns or apply actions) |
| Environment access grants (`GET /api/access-grants`, `GET /api/access-inventory`, revoke, `POST /api/access-grants/:id/credential`, `…/steps/:stepId/complete`) | Rust, held to recorded answers with their audit entries; finishing setup closes the run's "Verify setup" approvals and appends `approval.resolved` with the projection. The agent's access tools are Rust too (below). With both switches the verify step and the identity and write decisions are Rust too (`approval.resolve`, "Resolving approvals"). Still TypeScript: the per-project inventory the run context snapshot reads |
| Project MCPs and configuration values (`GET /api/projects/:id/mcps`; `project.mcp.save`, `remove`, `credential`, `oauth.start`, `oauth.disconnect`; `GET /api/mcp-oauth/callback`; `config.value.save`, `revoke`) | Rust, held to recorded answers with what each leaves in the credential store, the request ledger and the PM conversation. The `projects` hint and the `config.updated` chat row reach open clients through the stream bridge; a saved value also sends `ticket-access`, on which the planning service starts the tickets it unblocked. The OAuth sign-in (`domain/mcp_oauth.rs`: discovery, dynamic registration, PKCE, the callback's code exchange) is held to answers recorded against a stub authorization server, with every request it received (`tests/parity_integrations.rs`, `mcp-oauth`). Still TypeScript: renewing an OAuth server's tokens (for a run start and the renewal poll), what a run is leased, and the PM's `save_mcp` proposal and configuration requests |
| Announcing writes to `/api/stream` | The stream bridge ("Announcing writes", above) |
| `/api/stream` | Rust with `AUTOPILOT_STREAM=rust`, TypeScript with `typescript` (the default); `tests/parity_stream.rs` holds both to the same frames ("The stream", above) |
| Agent tools (`POST /api/agent/tools/*`: `memory-candidate` and `memory`, `status`, `playbook`, `repo-switch`, `attach-image`/`image`/`screenshot`, `access/propose`, `read`, `write` and `write/:id/status`, `authorize`, `complete`, `discovery`, `discovery/status`, `investigate/status`, and the image names of `POST /api/agent/tools`) | Rust, held to recorded answers (`tests/parity_agent_tools.rs`; recording discovery in `tests/parity_discovery.rs`, with every refusal and the record, approval and events each shape leaves) with the rows and events each leaves, including the token refusals (missing, unknown, expired, a finished run's, a tool the lease was not granted). The run token is checked against its `leases` row (`domain::agent_tools::active_run_for_token`, as `activeRunForToken`); workstream events go through `store::append_workstream` and a recorded playbook entry sends the `projects` hint. Recording discovery reads its schema, rules and wording from the contracts (`discovery::check_discovery_record`, `recorded_discovery`, `discovery_request`; `fixtures/discovery.json` holds both languages to the same answers); its access request or choice is answered through `approval.resolve` (Rust with both switches). The pull-request tools (`open-change`, `open-pull-request`, `open-pr`, `pr` and those names on `POST /api/agent/tools`) are Rust with `AUTOPILOT_PLUGIN_HOST=rust` (`tests/parity_run_hub_rest.rs`, "The pull-request agent tools") and forwarded otherwise. The server owns the paths and forwards, with `AUTOPILOT_WORKER_HUB=typescript`, `desktop/:op` (the run's VM through the TypeScript hub) and every investigation operation but `status` (targets read the hub's live connections; the rest run on a worker or hold watches in memory); with `rust` both are answered here ("The worker hub" above, `tests/parity_investigations.rs`) |
| Supervisor (`GET /api/supervisor`) | Rust (`domain/supervisor.rs`), held to recorded answers (`tests/parity_chat.rs`). Sending to and stopping the Head of Product and the voice agent (`POST /api/supervisor/messages`, `…/stop`, `POST /api/voice/messages`, `…/stop`) are Rust with `AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust`, with their turns ("Supervisor and voice turns in Rust", `tests/parity_supervisor_turns.rs`), forwarded otherwise. The voice fast tiers and the voice tools are Rust with both switches too, and `GET /api/voice/turns` always (`tests/parity_voice_threads.rs`) |
| The PM's tools (`POST /api/planning/tools`), the planning action, refinement and breakout routes, their `messages`/`stop` aliases and `chat.decide` | Rust with `AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust` ("Planning, breakout and canvas turns in Rust"), TypeScript otherwise; held to recorded answers with the rows and chat events each leaves (`tests/parity_planning_tools.rs`) |
| Installing, enabling and running plugins (`plugin.install`, `enable`, `disable`, `uninstall`; reloads; `plugin_runtime`, the tool library and the integrations' views) | Rust with `AUTOPILOT_PLUGIN_HOST=rust` ("The plugin host"), held to recorded answers under both values (`tests/parity_plugins.rs`); TypeScript with `typescript` (the default). Plugin code stays TypeScript, in plugin processes |
| Worker connections (`/api/worker`: hello, device identity and approval, a second process under one id, `hello.ok` with the vault, `plugins.update`, vault pushes, closing a rejected or removed runtime, `runtimes.status`) | Rust with `AUTOPILOT_WORKER_HUB=rust`, TypeScript with `typescript` (the default); `tests/parity_runs.rs` holds both to the same frames and rows ("The worker hub", above) |
| The workstream lease table | In Postgres for both processes (`leases`; "The lease table", above). With `rust` this server fences and renews lease messages, answers heartbeats, expires, adopts and rebuilds at boot (`domain/lease_fence.rs`, `domain/run_checkpoint.rs`); `tests/parity_runs.rs` holds both hubs to the same frames and rows through renewal, a forged and a stale fence, expiry and re-grant, and a restart, and races a completion against an expiry |
| `run.cancel`, `run.message` | Rust, held to recorded answers with the events and run rows they leave (`tests/parity_run_commands.rs`). The cancellation reaches the worker through the stream bridge's `cancel-run`: the TypeScript hub relays it, or with `AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust` this server's hub sends it (`keepWork` from `run_steering_interrupts`; `tests/parity_hub_link.rs`). The TypeScript cases stay for in-process callers (archiving, the chat engine) |
| Dispatch (free slots, fairness across sources, which queued workstream run) | Rust with `AUTOPILOT_WORKER_HUB=rust` (`domain/dispatch.rs`, "Dispatch" above), TypeScript with `typescript`; `tests/parity_runs.rs` holds both to the same frames and rows. The grant is still built by the TypeScript hub, which the dispatcher asks over the link |
| Runs: building a grant, the turn sources, a run's events and completion, requests that wait for a worker's answer; `workstream.archive`, `approval.resolve`, `workstream.integrate`, the agent tool routes still TypeScript (above), watches | With `AUTOPILOT_WORKER_HUB=rust` and `AUTOPILOT_PLUGIN_HOST=rust` a workstream run's grant, events and completion are Rust, and so are `workstream.archive`, `openChange`, `markReady`, `fixConflicts`, `unpushed.discard`/`retry`, `approval.resolve`, `workstream.integrate` with the change-request poller, and the pull-request agent tools (`tests/parity_run_hub_rest.rs`) ("A workstream run's lifecycle with the plugin host"; a ticket's restart and the chat's next message are still asked of the TypeScript API). Otherwise still TypeScript, behind the link. The other turn sources and the requests that wait for a worker stay TypeScript. The reviewer's Verify step (`workstream.verify`) is Rust with both switches too (`domain/workstream_verify.rs`, `domain/checkout_provisioning.rs`, the port of the local checkout provisioner): the computer that has the checkout, else one that prepares it from the branch under a checkout lease, the step run through `workspace.exec` on this server's hub, the forge credential of a forge branch sealed by the plugin host, and a capture kept on the latest run (`tests/parity_grounding_verify.rs`); otherwise the TypeScript command runs it. Investigation commands and watches are this server's with `AUTOPILOT_WORKER_HUB=rust` ("The worker hub") |
| Verify steps and step runs (`GET /api/workstreams/:id/verify-steps`, `POST …/verify-steps/:step/run`, `GET`/`DELETE /api/step-runs/:id`) | Rust only (`routes/verify.rs`, `domain/verify_steps.rs`, `domain/step_runs.rs`), held to answers recorded from the TypeScript handlers (`tests/parity_verify_desktop.rs`: the steps and their refusals, and live runs of a failing, a passing, a stopped and an unstartable step with their output paged by `after`). A step run is a process group this server starts in the checkout and keeps in its memory, its output counted in UTF-16 units as before; the server stops them when it stops |
| Verify activity (`GET /api/workstreams/:id/verify-status`) and checkout leases | `workstream.verify` keeps what it is doing in `verify_activity` and its checkout leases in `checkout_leases`, written by whichever side runs the step (this server with both switches, which then clears both when it starts; the TypeScript API otherwise, clearing them at its own start), since a step in flight ends with that process. A disconnected computer's checkout leases end with it. This server answers `verify-status` from the row and authorizes a checkout lease's token on `/api/git` (`domain/checkout_provisioning.rs`). `tests/parity_verify_desktop.rs` reads the activity while a scripted worker runs a Verify step, under both hub values |
| Virtual desktops (the kept desktop's viewer: `GET /api/workstreams/:id/desktop`, `…/frame`, `POST …/resume`, `…/suspend`, `…/input`; `POST /api/agent/tools/desktop/:op`) | Rust with `AUTOPILOT_WORKER_HUB=rust` (`domain/virtual_desktop.rs`, `routes/desktop.rs`; "The worker hub" above), TypeScript with `typescript`, since the relay needs the socket. `tests/parity_verify_desktop.rs` has a scripted worker answer state, resume, input, frames, a refused suspend, the agent's screenshot, command and click, the refusals, a kind the worker does not run, a desktop turned off, and a disconnect while asked, and requires the same answers and worker frames under both values. The run brief (`desktopPrompt`) is built with the Rust grant; with both switches a finished workstream's `desktops.release` is sent by this server (`WorkerHub::release_desktops`) when it archives or integrates it. A computer that was away gets it on its workspace probe, which this server decides with the Rust hub |
| Git's smart HTTP (`/api/git/<repoId>.git/info/refs`, `git-upload-pack`, `git-receive-pack`) | Rust for a workstream lease's token (`domain/git_http.rs`, `routes/git.rs`): the token must be the active, unexpired `leases` row's for that repository, as in `authorizeGit`, and `git http-backend` runs with the same environment, hidden refs and pre-receive hook (`GIT_PRE_RECEIVE_HOOK`, from the contracts), its input and output streamed. A push only moves the lease's ref; the completion reads it. A Verify step's checkout lease token is served here too: the lease is its `checkout_leases` row (`domain/checkout_provisioning.rs`, as `CheckoutLeases.authorizeGit`), fetch only (a push is refused with 403). Any other token is refused with 401, as the TypeScript endpoint did, and without an `http-backend` the route answers 404 as one that does not exist, so nothing is forwarded. `tests/parity_git.rs` clones, fetches and pushes through both with a valid, unknown, expired, completed and other repository's token, and compares outcomes, refs and lease rows |
| Diffs (`GET /api/workstreams/:id/diff`, `GET /api/runs/:id/diff`) | Rust (`domain/diffs.rs`, over `domain/repo_manager.rs`), including the mirror writes a read makes first (cloning, the config rewrite, fetching the branch from a local source or the remote, fetching the base), under the mirror lock ("Mirror writes"); held to recorded answers under both hubs (`tests/parity_git.rs`). What needs the forge plugin (a `forge` workstream's comparison, a linked change request's own diff) is read through the plugin host's `forge.call` with `AUTOPILOT_PLUGIN_HOST=rust`, and forwarded to the TypeScript handler otherwise, as is a fetch from a forge's remote with the `typescript` hub (no link to lend the credential) |
| Terminals (`GET`/`POST /api/workstreams/:id/terminals`, `GET`/`POST /api/repositories/:id/terminals`, `GET /api/terminals/:id/output`, `POST …/input`, `POST …/resize`, `DELETE /api/terminals/:id`) | Rust only (`domain/terminals.rs`, `routes/terminals.rs`): every shell lives in this process, a login `$SHELL -l` in its own session on a pty from `openpty`, with the same environment, sizes, names, 200,000-character replay, output stream, exit codes and hang-up on close and at shutdown. Opening one first prepares the checkout: a workstream's `home` checkout (`ensureHomeCheckout`) or a repository's main-branch checkout (`ensureMainCheckout`, in `.data/main/<repoId>`), written under the mirror lock and fetched with the forge's credential through the worker hub (`domain/repo_manager.rs`). Without the Rust hub that credential is the TypeScript API's, so it is asked instead, on its loopback port and with the caller's credentials (`POST /api/internal/checkouts/workstreams/:id`, `…/repositories/:id`, answering `{ cwd }`). This server never forwards `/api/internal/…`. Terminals were never announced on `/api/stream` and never ran on a worker. `tests/parity_terminals.rs` holds the answers and what a real shell does (typed input, sizes, cwd, environment, UTF-8, resizes, the replay cap, exit, close, shutdown) to what the TypeScript handlers did. Differences: a shell that cannot be started reports `[terminal error: …]` and exits with a null code (the Python helper printed a traceback and exited 1), and the shell no longer inherits the TypeScript child's own variables (its private `PORT`, `DATABASE_URL`, the hub link secret) |
| A change request's state, CI (`GET /api/workstreams/:id/change`, `…/ci`, `…/ci/runs/:runId`, `PUT …/ci-source`, `GET /api/projects/:id/ci`) | Rust through the plugin host with `AUTOPILOT_PLUGIN_HOST=rust` (`routes/forge.rs`; "The plugin host"), held to answers recorded from the TypeScript handlers with the `change.observed`/`ci.observed` events and the readings they leave (`tests/parity_forge.rs`); TypeScript with `typescript`, whose handlers stay for it. The change-request poller is Rust with the hub too ("Integrating a workstream"); the CI watch stays TypeScript |
| The plugin tool route (`POST /api/agent/tools/call/:key`) | Rust with `AUTOPILOT_PLUGIN_HOST=rust` (`routes/plugin_tools.rs`), held to recorded answers (`tests/parity_forge.rs`); TypeScript with `typescript` |
| Event store reads and rebuilds, the remaining commands, chat, planning, design | Last: everything else depends on them |

Known gaps:

- Harnesses defined by an **installed** (isolated) plugin are put in effect
  only by the TypeScript API. Built-in harness plugins are read by both.
- `PUT /api/routing/selection` writes the project's *effective*
  configuration back, resolving the global harness defaults into the
  project's own. The port keeps that behaviour for parity; it should be fixed
  on both sides together.

## Settings

| Variable | Meaning |
|---|---|
| `PORT`, `AUTOPILOT_HOST`, `DATA_DIR`, `DATABASE_URL`, `AUTOPILOT_API_TOKEN`, `AUTOPILOT_WORKER_TOKEN`, `AUTOPILOT_API_URL` | As before; both sides read them. |
| `AUTOPILOT_DB_RECOVERY=1` | Start the embedded engine with damaged pages zeroed. |
| `AUTOPILOT_NODE` | The `node` used for the TypeScript API (default: `node` on `PATH`). |
| `AUTOPILOT_REPO_ROOT` | The checkout holding `apps/api` (default: found from the working directory or the binary). |
| `AUTOPILOT_LEGACY_API_PORT` | A fixed port for the TypeScript API (default: a free one). |
| `AUTOPILOT_LEGACY_API_URL` | Use a TypeScript API that is already running instead of starting one. |
| `AUTOPILOT_LEGACY` | `on` (default) or `off`: with `off` no TypeScript API runs at all ("Running without the TypeScript API"). |
| `AUTOPILOT_WORKER_HUB` | `typescript` (default) or `rust`: who holds the workers' sockets ("The worker hub"). |
| `AUTOPILOT_STREAM` | `typescript` (default) or `rust`: who serves `/api/stream` ("The stream"). |
| `AUTOPILOT_PLUGIN_HOST` | `typescript` (default) or `rust`: who runs the plugins ("The plugin host"). |
| `AUTOPILOT_PARITY=1` | Requests with `x-autopilot-legacy: 1` are answered by the TypeScript API even on routes the server owns. Tests only. |
