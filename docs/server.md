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
        └─ plugin_host ─┬─► built-in plugins, native Rust ──────┤  embedded PGlite
                        └─► one autopilot-plugin-runner per installed plugin
```

- **Auth** is `src/auth.rs`: the operator token, the worker token, the
  public paths and CORS, checked before any handler.
- **An unknown route** (`proxy::unrouted`) is a CORS preflight, else the
  operator refusal, else Fastify's 404 as the TypeScript API sent it:
  `{ message: "Route <METHOD>:<url> not found", error: "Not Found",
  statusCode: 404 }`.
- **Every response** carries `x-autopilot-served-by: rust`, so a failing
  request on a deployed control plane says what answered it. The server logs as `[server]`, each plugin as
  `[plugin <id>]`.

The Docker image's API target is `autopilot-server` and
`autopilot-plugin-runner` alone: the built-in plugins are compiled in, so it
needs no checkout. Its base is Debian 13, since the embedded PGlite engine
needs glibc 2.38 or later. The smoke test (`deploy/docker/smoke-test.sh`)
checks the server started, health and a forge read through the plugin host, every built-in plugin loading,
auth, a worker enrolling and a scripted run reaching review.

## The database

With `DATABASE_URL` set (the cluster), the server uses that Postgres.
Without it, it runs embedded PGlite (the `pglite-rs` crate) in
multi-process mode: real Postgres sessions on a private unix socket. The files are in
`DATA_DIR/pgdata-native`.

**The embedded Postgres has no timers.** `pglite-rs` builds it without them, so
the timeouts Postgres has for a statement or a lock do nothing there, and
Postgres does not end a deadlock: both transactions would wait until the
server stops. The server therefore looks itself, once a second on a connection
of its own (`src/deadlocks.rs`). When statements wait for each other in a
circle it cancels the one whose transaction began last, which fails with
"canceling statement due to user request" (57014), and logs
`database statements waited for each other`. A statement that merely waits long
is left alone. A Postgres in `DATABASE_URL` ends deadlocks itself, so the
server does not look there. The server tests run without the watch unless they
start the whole server, so that a deadlock shows up as a test that hangs.

**What writes runs, leases, devices and tickets takes its locks in one
order**, so that this stays a safety net:

1. `device_holds::alone`, for whatever changes which device is held or made.
2. The workstream's advisory lock (`projector::lock_workstream`), before any
   row of its runs, leases or ticket. A transaction that ends a device takes
   those of all its runs first (`lease_fence::lock_workstreams_on`).
3. Rows: a note before its ticket.

The server tests (`apps/server/tests/support`, `Database::open`) do the same
per test: an embedded engine in a temporary directory, or, with
`DATABASE_URL` set, a schema of their own in that database (every connection's
`search_path` points at it), since a workstream's login may not create
databases. A schema is dropped when its test closes the database, or by the
next run once the process that made it is gone.

An embedded engine ends with its test, also when the test or nextest is killed
with SIGKILL: a small shell process beside it (`scripts/stop-with-test.sh`,
started by `Watchdog` in `tests/support/cleanup.rs`) notices that the test is
gone, stops Postgres and deletes the folder. It knows its Postgres by the
folder's whole path, since two tests can have folders of the same name in
different places. The `autopilot-server` a test
started has one too, and so has the one of the developer portal's contract
tests, with its database (`tools/dev-portal/src/contract/watchdog.ts`). A
folder that is left all the same (`.tmp*/pg`, after a power cut) is deleted by
the next run once it is an hour old and no server uses it.
`AUTOPILOT_TEST_DATABASE_DIR=<folder>` puts the databases somewhere else than
the system's temporary folder, such as on a bigger disk; the sweep then looks
there.

At every start, before anything reads the database (`db::boot_database`),
the server applies the schema: the tables, the migrations, then the indexes,
from `crates/contracts/data/database` (`schema.sql`, `migrations.sql`, one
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
  `design_executions`), which that build moved into the chat store.

The engine's PostgreSQL runtime is unpacked once into the system temp
directory, where every server and test run on the computer uses it. Every
night (03:35) macOS deletes the files there that were neither read nor changed
for three days. The unpacked files keep the dates of their archive, so without
more all but a few are deleted the first night, also from under a running
Postgres. `src/pglite_runtime.rs` prevents that: it opens every embedded
database, and marks the runtime's files as read at each open and every twelve
hours while a server runs. A runtime that misses its core files all the same
is moved aside and unpacked again, by one process at a time.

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
plugin host stores the result on the row, `project_integrations.published`
(`PublishedIntegration`, never a secret), on every reload and after every
write to a connection or to a credential its tracker shares. A new writer to
`project_integrations` asks the plugin host to publish it
(`PluginHost::publish_integrations`, with the row's `id` or a `provider`). A ticket's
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
  8000-byte limit. The shapes are `crates/contracts/src/stream.rs`.
- `domain::store::append_chat` stores a chat row and announces it in one
  transaction. `domain::store::append_workstream` stores workstream rows,
  refreshes the projection (`domain/projector.rs`) and announces both in the
  caller's transaction, under the workstream's advisory lock
  (`pg_advisory_xact_lock(hashtextextended(id, 0))`).
  `tests/parity_workstream_events.rs` holds every projected row to a
  recording.

**The server listens on the channel on one connection**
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
- **What each computer has.** A `runtimes` row is a device: a place work can
  run. Every device sits on a host (`hosts`, the machine that offers it, with
  the desktop drivers it has and whether each is ready); a worker's own
  computer is one host with one device, and `runtimes.kind` says what the
  device is (`physical`, or a VM or container the worker found itself in).
  Each hello replaces the device's **measured** facts in `device_facts`
  (`domain/devices.rs`, over `autopilot_contracts::devices::device_report`):
  its system, Docker and harnesses, which every worker reports, and the
  results of the probes in `crates/contracts/data/device-probes.json`, which
  the worker runs at hello and every ten minutes (`apps/worker/kit/src/probes.rs`).
  The capabilities, drivers and facts of one hello are stored in one
  transaction, and a dispatch pass reads them in one snapshot (`dispatch.rs`
  `fleet`), so it never decides with halves of two hellos.
  A person **declares** what cannot be measured (Settings → Computers, or
  `POST /api/devices/{id}/facts`). When both name a key, the measured one
  counts. Facts say what exists and never hold a secret. `GET /api/devices`
  and the `list_devices` tool (`ap device list`) read them, and dispatch
  matches a run's needs against them ("Dispatch", below).
- **The workspace mode.** `hello.ok` names the hub's probe
  (`DATA_DIR/install-id`), and the worker's `workspace.probe` is answered
  here (`WorkerHub::on_probe`, a port of `mode_for`): `shared` when it read
  the same id, else `git` when it advertised the git transport and this git
  has `http-backend`, else `none` (connected, no leases). A connection that
  just became `git` or `shared` is sent `services.release`,
  `desktops.release` (when it runs desktops) and, over `git`,
  `workspaces.release` for the 2000 most recently finished workstreams, so
  a desktop kept across a worker restart goes once its workstream is done.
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
- **How a turn ends.** A worker keeps a turn's `complete` until the server
  confirms it (`apps/worker/src/completions.rs`): it sends it at once, after
  each `hello.ok`, and every five seconds, and its hello lists the lease in
  `activeLeases` meanwhile, so it is adopted and not interrupted. The server
  answers `complete.ok` with the `runId`, `leaseId` and `epoch` once the
  ending is stored (a run's on its lease, another turn's on its row), and
  again for a repeat of one it has (`domain/completions.rs` `has_ended`). A
  stale error for that lease settles it too, which is what an older server
  answers to a repeat. The worker keeps completions in memory: when its
  process ends first, or it stays away for longer than the lease lives, the
  run is recovered and runs again.
- **Ending a run.** The hub ends the run of a stored completion in a task of
  its own. Every ten seconds, and at boot, it looks for a stored completion
  whose run has not ended (`finish_taken`) and tries again, one attempt at a
  time, waiting longer after each failure (5 s up to 5 min). When the eighth
  attempt fails, after about a quarter of an hour, the run ends as failed with
  the reason.
- **Dispatch** ("Dispatch", below) decides which connection has a free slot,
  which source's turn it gets and which queued run, and the hub sends the
  grant.
- **The virtual desktop.** The kept desktop's viewer
  (`GET /api/workstreams/:id/desktop`, `…/frame`, `POST …/resume`,
  `…/suspend`, `…/input`) and the agent's `POST /api/agent/tools/desktop/:op`
  are answered here (`domain/virtual_desktop.rs`): the hub sends
  `desktop.exec` to the connection holding the run's computer, only if its
  worker knows that kind of desktop (`drivers` in its hello; the worker
  answers with the reason when its driver is not ready), and takes the worker's
  `workspace.exec.result` for that request id. A request still waiting when
  the socket closes is answered as the TypeScript hub answered it.
- **What a worker says about its computer.** The commands that ask a worker
  to change its machine and wait (`harness.install`,
  `harness.models.refresh`; `domain/runtime_commands.rs`) send their request
  to the named runtime or else `rt_local` or the one connected longest, and
  take the result: a refresh's model lists are written into `runtimes.capabilities` (`domain/runtime_reports.rs`) before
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
`repo_manager::Mirrors`: clone, config rewrite, `set_remote`, branch and base
fetches, fast-forward. Every write holds the mirror's Postgres advisory
lock, `pg_advisory_lock(MIRROR_LOCK_KEY)` over the mirror's directory name
(the key is in the contracts), for the whole git command.
Writes queue per mirror in memory too, so a long clone holds one connection,
not one per waiting request. A holder dropped mid-write closes its
connection rather than return it to the pool, which releases the lock.

A fetch or clone needs the remote's credential. The local fallback has none;
for a remote a forge owns (`plugin_runtime`'s forges, as `provider_for_remote`)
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
2. **What is held.** A slot counts the runtime's active `leases` rows, the
   runs on their way to it (`env_switches` that are open), plus
   the `running` rows of its planning, breakout, canvas, design and
   supervisor `chat_turns` and its `node_turns`, counted afresh each pass.
3. **Which job goes where.** The pass reads every queued run, node turn and
   chat turn once, oldest first, leaving out those whose workstream already
   has one in flight. Each computer with a free slot then names the job that
   slot is for: the sources (workstream, node, planning, design, supervisor)
   take turns on each computer, and within a source it is the oldest job that
   fits that computer. Jobs are granted one at a time until no free computer
   has one, at most ten passes per wake. So a job nothing can run never
   blocks the queue, a younger job passes an older one of its kind only on a
   computer the older one cannot use, and a busy computer elsewhere never
   costs a job its turn (`verification/routing`).
4. **What fits.** `domain/placement.rs` compares the job with that one
   computer, never with the fleet: the computer its workstream is tied to,
   the harness and model, and its **needs** (below); then
   `workstream_grant::refusal` checks what takes a query (Docker for the
   project's services, the account's credential, the vault, the workspace
   mode), once per job and computer in a pass and only for a computer with a free slot. The grant checks the same
   things again when it claims.
5. **Why.** Every placement writes a `placements` row: the computer, the
   reason, the needs, the guesses it dropped, and what came of every other
   computer. A job that waits has one row without a computer, changed only
   when its reason changes, and what the user has to do something about is
   also the job's `waiting` text. `GET /api/placements/{jobId}` reads the
   latest one; `ap status` prints it, and the app shows it on the run's Run
   tab ("Why this computer", or "Why it waits"). `GET /api/placements`
   (`domain/open_work.rs`) lists the open runs with theirs and the computer
   an agent moved a run from; Settings → Computers shows that list.

6. **When.** The hub listens on the stream for `run.queued` and the `board`,
   `planning` and `design` hints (`WorkerHub::run_bridge`), and dispatches
   on a hello, an approval, every lease it ends and a five-second sweep. A
   failed pass is retried two seconds later.

**Needs.** A run's `needs` are conditions on device facts
(`autopilot_contracts::needs`): `os=macos`, `toolchain.xcode>=16`,
`docker.ready`, `device=rt_…`, with short forms (`macos`, `xcode>=16`,
`docker`, `gpu`). A **must** is never dropped: the run waits and says which
computer has it, even one that is offline. A **guess**, which only Autopilot
makes, counts as a must while a connected computer with a free slot that could
take the run meets it, and is dropped and recorded otherwise, so it never
holds a run back.

`task.create`, `projectTask.create`, `projectTask.update`, the `delegate` tool
(`ap delegate --needs`) and the planning actions `create_task`, `update_task`
and `delegate` take needs, and what they state is a must. When a run is
created, `domain/job_needs.rs` gathers the rest and `domain/need_guesses.rs`
works it out, each with what it came from (`because`):

| Source | Gives |
|---|---|
| The ticket's own list (`project_tasks.needs`) | musts. A list a person wrote is complete: nothing is guessed beside it, and an empty one means any computer. An agent's entries stand beside the guesses. |
| The playbook's `needs` entry | one rule a line: `docker` for all work, `apps/ios/** -> macos, xcode>=16` for one folder. A must for all work and when the ticket writes out a path in the folder; a guess when only a word matches the folder's name. |
| The repository's files | guesses from `domain/need_signs.json`. A sign counts when its folder holds at least half of the repository, or the ticket is about it. |
| The ticket's words | guesses, for what no file shows (`CUDA`) or when the files could not be read. |
| Earlier work in the same folders (`runs.touched`) | guesses, when two of the last three workstreams there stated the same need, or the last three ended on one system and work elsewhere in the repository did not. |

The file list comes from the forge (`files`), or from the server's mirror, and
what is kept of it (`repository_layouts`) is read again after an hour. A source
that cannot be read within six seconds gives no guess and never stops the work.
A workstream's follow-ups and retries keep its needs, with what the ticket says
now in place of what it said then; a question about the work does not.
`GET /api/project-tasks/{id}/needs` answers what a ticket's next run would need.

**Ranking.** `Fleet::best` compares every computer with a free slot that fits a
job, whatever kind of work each is due next. The first difference decides:

| Order | A computer comes first when | Why there |
|---|---|---|
| 1 | it last worked on the same workstream or chat | It has the checkout and the session, which costs more to give up than a busier computer. |
| 2 | it is the user's own, not one Autopilot made | |
| 3 | it has more of the guessed needs | |
| 4 | it has a slot to spare | A slot is **kept** for each other waiting job whose checkout is there or that no other free computer can take, and so is the last one of a computer that is at work and has something no other has. |
| 5 | a smaller share of its slots is in use | |
| 6 | it has fewer abilities no other connected computer has | At equal load plain work leaves the Mac alone. |
| 7 | it has more free slots, then: it connected first | |

So plain work never passes an idle Mac for a busy box only because the Mac can
do more: it does only when a job that waits now is about to take the Mac's
slots. Load is slots in use. Workers do not report CPU or memory, so a
computer's number of slots stands for its size.

By default ranking is only **recorded**: free computers are served in the order
they connected, one job each per round, and each takes the oldest job it fits
of the kind it is due. Set `AUTOPILOT_PLACEMENT=ranked` on the server to let
ranking decide:

- The oldest job that a free computer would take is placed first, on the best
  of all free computers that fit it, also one that is due other work.
- That computer takes a job **out of turn** only when no older job that fits
  waits for its free slots. Otherwise work only that computer can do could wait
  for ever, as the [routing model](../verification/routing/README.md) shows.
- The turn is spent on the computer that would have taken the job. The one that
  got it is still due what it was due.
- The first claim of a new workstream only has its workspace prepared, which
  wakes dispatch when it is done. Until then the run is not offered to the next
  best computer.
- A chat turn can wait one run longer than it does by default, when an older run
  goes back to its checkout on the only computer that fits the chat.

A run that moves (`ap env switch`) always picks the best computer. It uses the
order above when ranking decides; until then it looks at special abilities
before load, as it did, and does not see what other work waits for.

**The record.** A placement says in `preferred` which computer ranking wanted
when the job went to another one, also when that computer fitted but a try to
start the job there did not go through. An empty `preferred` means ranking
compared every free computer that fits and wanted the same one. `considered`
has each computer's verdict, where one whose free slots older work waits for is
`unfit`, and its `standing`, taken just before the job got its slot: `inUse`
and `free` slots, `kept` ones (null when there was nothing to compare), and
`hasCheckout`, `made`, `guesses` and `special`. A placement without `standing`
is from before this was recorded and compared only the computers that asked for
the same job, so its empty `preferred` proves nothing; leave those out. To see
how often ranking disagrees, and with what load:

```sql
select p.created_at, p.job_kind, p.device_id, p.preferred->>'deviceId' as wanted,
       p.preferred->>'reason' as why, jsonb_path_query_array(p.considered, '$[*] ? (@.standing != null)') as saw
  from placements p
 where p.device_id is not null
   and jsonb_array_length(jsonb_path_query_array(p.considered, '$[*] ? (@.standing.kept != null)')) > 1
 order by p.created_at desc;
```

A second transcript in `tests/parity_runs.rs` (`live/runs-dispatch`) holds
dispatch: two computers of different capacity, a design turn holding the
only slot of the computer that runs its harness, runs granted oldest first
past one the grant refuses and one whose harness no computer offers, a full
computer skipped, and completions freeing slots.

### Phones on USB

A phone is an **attached device**: no harness runs on it, an agent drives it
from the computer its cable is in. `attached_devices` holds one row per phone,
found again by its own serial number or UDID, so its name and permission stay
with it on every computer. The API never shows that number.

**Found by the worker** (`apps/worker/src/phones`). Android phones come from
`adb track-devices`, which tells each change at once. iPhones and iPads come
from `devicectl list devices` every 10 seconds, on a Mac with Xcode selected.
The worker sends everything it sees as `phones.report` when that changes, after
each hello and once a minute. Your own emulators and simulators are left out.

| `state` | Means |
|---|---|
| `ready` | It can be used. |
| `attention` | A person must do something on it first: allow USB debugging, tap Trust, turn on Developer Mode, unlock it. `attention` says which. |
| `absent` | It is not connected, or its computer is offline. |
| `making`, `removing` | An emulator or simulator that its computer is making or deleting (next section). |

**Allowed once.** A new phone is `ask`: agents leave it alone until someone
says yes in Settings under Computers (`POST /api/attached-devices/{id}/permission`).

**A need for a phone** names the system and then what else that one phone must
have: `android-device`, `ios>=18,physical`, `android-device,form=tablet`. It is
stored as one need (`ios>=18+physical`). Two of them take two phones.

**Placement** (`Fleet::lacks`) sends such a job to the computer a fitting phone
is connected to. Only when no computer with such an Android phone has the rest
of what the job needs may another computer take it, and use the phone from
there; an iPhone is only used from its own Mac. A phone that is there but busy
counts. When none can be used, the wait says what the person can do: connect
it, allow it or unlock it.

**Held while in use** (`domain/device_holds.rs`; `verification/attached` is the
model). `ap device attach --needs android-device` takes every phone the run
wants at once, or keeps its place in line, oldest first. A row in
`device_holds` names the run's lease. The worker opens and closes the access
(`phones.holds`) and says how far it is with every `phones.report`; only its
word that a phone is closed and cleaned gives the phone to the next run.

| A run loses its phone when | |
|---|---|
| it gives it back, or its lease ends | at once |
| someone takes the permission back | at once |
| the phone is away | after 3 minutes, or 10 after `adb reboot` |
| it does not use it and another run waits | after 10 minutes |

**An adb address per run** (`apps/worker/src/phones/relay.rs`). The run's
`adb`, and Gradle or Flutter with it, talks to a relay that shows the phones
the run holds and the emulators it started itself, and leaves `adb kill-server`
without effect. It notes what is on the phone before and after anything that can install, on disk
first, so an app installed with plain `adb` is removed too, also after a
worker crash. An app that was there before is never removed, even when the run
installed over it; the run's timeline says so. On an iPhone only `ap device
install` is tracked. The platform never erases a phone and never changes its
settings.

**From another computer** a run uses an Android phone through its plain `adb`
as well (`apps/worker/src/phones/far.rs`). The run's relay shows the phone
under its serial number, or an emulator under its `ap-…` name, and leads what
is sent to it over a link (next section) to the relay on the phone's own
computer, which holds, notes and cleans as for a run there. Ports that `adb
forward` and `adb reverse` open are on the run's computer. It is slower than
next to the phone, so placement still prefers that. It needs `adb` on the run's
computer and a current worker on both; without them the `ap device` commands
work alone.

`ap device install`, `launch`, `ui`, `tap`, `type`, `screenshot`, `record` and
`logs` are carried out by the phone's computer (`phone.exec`).
Files pass through `/api/agent/tools/device-files/{id}`, kept for an hour at
most. Screenshots and recordings always go that way, so the worker writes no
file for a run that may be on a made device. For an iPhone the run moves to its Mac: `ap env switch --needs
"ios>=18"` keeps the phone for it before it moves.

### Using another computer without moving

`ap device exec`, `shell`, `cp` and `forward` use another computer for a moment
while the run and its lease stay where they are (`domain/reach.rs`;
`verification/reach` is the model). For more than a few commands, `ap env
switch` moves the run.

**A link** connects the two. The run's `ap` asks for one (`link_device`), the
server tells the other computer (`device.link`), and both connect to
`/api/agent/tools/device-links/{id}`, each with a token that works once. The
server passes the bytes on unread. Neither computer needs to reach the other,
and large copies do not hold up the heartbeats on the workers' own connection.
Inside a link many streams run side by side (`crates/reach`, yamux): one per
command, file or connection.

**It ends with the run's turn.** The server checks the leases every 2 seconds
and closes the links of one that ended. An end that hears nothing for 30
seconds gives up by itself, before a lost worker's run can start again. What a
link started ends with it: a command is killed with everything in its process
group, also when the worker there dies (`apps/worker/src/guarded.rs`). So a
server on another computer runs for as long as the `ap device exec` that
started it. A newer turn of a run is let in only once the older one's work
there has ended. A server restart ends every link.

**What a command gets**: the user's own rights, their home folder, the
environment without the worker's own settings and tokens, and an `adb` that
shows only the phones the run holds there.

**Who may use what.** Agents use the user's approved computers without asking.
One that is declared `shared` or `production` in Settings under Computers is
asked for once per run (`approvals`, action `device_reach`), also before a run
starts there, moves there or gets a container there. The same answer holds for
all of these (`domain/device_permission.rs`). A computer the user chose for the
work needs no question. The run's timeline says which computers it used.

### Emulators and simulators

A run that asks for `android-device` or `ios` without `physical` gets an
emulator or simulator that Autopilot makes, keeps and reuses. It is a row in
`attached_devices` like a phone, with `template` set, and is held, waited for
and given back in the same way. Your own emulators and simulators are never
used, changed, deleted or shown to a run.

**What a computer can make** comes with its `phones.report` (`makes`, kept in
`hosts.makes`), so placement counts it as something the computer has. A Mac with
Xcode offers the newest plain iPhone and an iPad of each installed iOS version.
A computer with the Android emulator and hardware acceleration offers a phone
and a tablet of each installed system image. Nothing is downloaded for it: an
agent that needs another Android version installs its image with `sdkmanager`.

**Recorded first, then made.** The server writes the row as `making`, with the
name the device will have (`ap-…`), and sends the whole list of what should
exist (`phones.holds`, `made`). The worker makes what is missing and deletes
only what it wrote down itself and no longer finds in the list
(`apps/worker/src/phones/made.rs`). What it cannot make or start is reported
with the reason and tried again, less and less often.

**Three for each computer** (`MAX_MADE`), emulators and simulators together. A run
gets, in this order: a free one that fits, a new one, or a real phone when the
computer can make nothing that fits. When all three exist, the free one unused
longest is deleted first; it counts until the computer says that it is gone. One
that a run holds is never deleted, so with three in use the run waits.

**Off when idle.** One that no run had for 10 minutes is turned off. It stays on
disk, and starts again for the next run or to be cleaned.

**Cleaned after every run.** The worker notes the added apps, the files and the
settings of a new device once, before any run has it, and compares with that when
a hold ends, also after a crash:

| | Android | iOS |
|---|---|---|
| Apps | every app that was not there, however it was installed | the same |
| Files | in shared storage and `/data/local/tmp` | photos and the Files app |
| Settings | language, dark mode, text size, animations, rotation, location, proxy, flight mode, display size, accessibility services | language and region, dark mode, contrast, text size, motion and transparency, location, permissions, status bar, keychain |

Changes inside apps that came with the system, and changes made as root, stay.
After three failed attempts the device is out of use, with the reason and a
**Reset** button in Settings (`POST /api/attached-devices/{id}/reset`), which
deletes it. A run that wants its own emulator or simulator factory-fresh uses
`ap device erase`; a real phone is never erased.

**Tapping and typing.** `ap device ui` lists what is on the screen with the
place to tap, in pixels of a screenshot. Android has its own tools for this
(`input`, `uiautomator`), also on a real phone; `input` types plain ASCII only.
On a simulator the worker installs
[WebDriverAgent](https://github.com/appium/WebDriverAgent), fetched once as a
prebuilt release and checked against its digest (`runner.rs`), which listens on
this computer only. It starts before a run gets the simulator, so the run's app
stays in front. A real iPhone would need a copy signed with the user's own
certificate, so there these three steps answer that a simulator or the
project's own UI tests are the way.

### Devices made on demand

When none of the user's connected computers can ever take a run, a computer
makes a container or virtual machine for it (`domain/made_devices.rs`). The usual
reason is the need `isolated`: a device that shares nothing with the user's own
computer. `macos` or `xcode` can be another, where only a Mac that is not free
for agents has them. A queue alone makes nothing; the run waits for its turn. The rules
are those of `verification/routing` and `verification/switch`.

**A device like any other.** It runs the same worker, so it is a row
in `runtimes` with its own lease, beside its row in `made_devices`. It connects
once with a ticket that only its host was given, and chooses its own token and
key then. It is never given the vault key: its host opens the credentials and
files that its leases need. Its agents sign in with accounts stored in
Autopilot, so a run whose account is only signed in on a computer does not
start there, and says so.

**Recorded first, then made.** The server writes the device and its claim
together, then sends the host the whole list of what should exist
(`devices.made`). The host makes what is missing, destroys what it made and no
longer finds in the list, and reports what it has (`devices.report`). A host
that never got an answer therefore leaves nothing behind.

**Templates** (`/api/device-templates`) say which image, how large, and what a
device made from it has. Five come with Autopilot: `Linux`, `Linux micro` and
`Linux Firecracker`, whose image each host builds, and `macOS` and `macOS Xcode`, whose images are
Cirrus Labs'. A run gets the first one that fits and that a computer can make.
When a new device lacks something its template promised, another is made after a
few minutes. When that one lacks the same, the template is not used until it is
saved again or the server restarts. A macOS image is large, so no other one is downloaded in
place of one that failed: the run waits and says why.

**What the host does** (`apps/worker/src/devices`). A `DeviceDriver` prepares an
image and makes, lists, suspends, resumes and destroys devices. A template names
its driver, and the worker says which ones it has (`deviceDrivers`) and which
are ready:

| Driver | Makes | Suspended | Needs on the host |
|---|---|---|---|
| `docker` | a Linux container | paused | Docker |
| `apple-container` | a Linux virtual machine of its own | stopped, disk kept | [`container`](https://github.com/apple/container) on an Apple Silicon Mac; the worker starts its service when it needs it |
| `firecracker` | a Linux virtual machine of its own | shut down, disk kept | Linux with `/dev/kvm` that the worker's user may use, and `mke2fs` (the package e2fsprogs). The worker downloads [Firecracker](https://firecracker-microvm.github.io) and a kernel itself |
| `tart` | a macOS virtual machine | stopped, disk kept | [Tart](https://tart.run) on an Apple Silicon Mac, and 35 to 140 GB of disk for an image |

Each device carries the worker's owner id, so two workers on one computer leave
each other's alone. A driver that does not answer is reported as `silent`, which
says nothing about its devices, rather than as "gone". A step that takes long
goes on beside the other devices. Everything else goes through the worker
inside, over one link: the host runs `docker exec`, `container exec`, `tart
exec` or the worker's own `microvm-exec` and both ends speak over its input and output. Over it the device reaches the control plane (also one on
`127.0.0.1`) and its project's services, which the host runs
(`docs/architecture/08-project-services.md`), has its secrets opened, and says how many runs it has, which
keeps the computer awake and its worker from updating under them. When the
host's worker stops it suspends its devices.

**What is inside a Linux device.** The `device` target of `deploy/docker/Dockerfile`, built by
the host for its own version of the worker, with the usual toolchain and
`sudo`. The user's instructions, skills, agents and commands come along, and
from Claude's settings only those that hold no secret and name no program.
Sign-ins, hooks and MCP servers stay behind.

**How a Firecracker device works** (`apps/worker/src/engines/firecracker`). It
needs no root, no network card and no setting on the host: everything goes over
vsock, which Firecracker offers as a file in the machine's folder. The machine
starts from the worker's own program (`microvm-init`), so it always has the
version of its host. That program answers for commands, files and ports in the
same way as the link between two computers (`crates/reach`), and keeps the
device's worker running. It also takes the device's network traffic from a TUN
device and has a process on the host (`microvm-keep`, one for each machine) make the
connections. So a device reaches what the host can reach, but not the host's
own `127.0.0.1` and not link-local addresses, where clouds keep their
credentials. It has IPv4 only, and `ping` does not work.

Its disk is made without Docker: the worker fetches the image from its registry,
unpacks it in a machine, and runs the scripts in `deploy/docker/setup`, which
`deploy/docker/Dockerfile` runs too. That takes a minute or two and is done
again every two weeks. A device starts from a copy of that disk in about two
seconds. An image of your own needs a user `node`, `git`, `tar` and `setpriv`,
and a registry that gives it without a login. Everything is in
`firecracker/` in the worker's data directory.

**What is inside a macOS device.** A copy of the template's image, which needs
Tart's guest agent (all but the `vanilla` Cirrus Labs images have it). The host
downloads the image once, adds the harnesses to a copy of it, and makes every
device from that copy, again every two weeks. The device then gets the host's
own worker program and the same configuration as a Linux one. The worker starts
with the desktop session, so a run can use the screen. One whose image has Xcode
makes simulators for its own runs the way any Mac does (above), so a run that
needs an iOS device can get such a macOS device. Tart keeps
images in `~/.tart`, or where `TART_HOME` says. A download stops while 10 GB of
the disk is still free, or when no device waits for it any more. macOS starts in
seconds from a fast disk and in minutes from an external one, so a device has 20
minutes to start.

**It lives as long as its workstream is open**, or as long as the switch that
wants it. It serves no other work, and is suspended when nothing ran on it for
10 minutes. Then it is `draining`: work that was never pushed is first packed
as for a switch (`device.rescue`), so the next run of the workstream continues
from it. A device that cannot save it is kept for a day. It is `gone` when its
host no longer has it, which ends a lease it still had in the same transaction.

**Three for each computer**, emulators and simulators counted, and of those at
most two with macOS, because Apple lets a Mac run no more at once. Virtual
machines the user or a desktop runs count for that too: then a device waits
until one ends, and says so. On a full host the free one unused longest gives way, never one in use. The oldest waiting job gets
the room: until it has it, no younger job continues on a device of that host.

`tests/made_devices.rs` plays a host through all of this.

### Moving a run to another computer

An agent that finds it is on the wrong computer asks for another one
(`ap env switch --needs …`, the `switch_computer` tool). `domain/env_switch.rs`
makes the other computer ready first and moves the run last, so until one
transaction commits the run is untouched where it is. The switch is a row in
`env_switches`, so a server restart picks it up where it was
(`verification/switch` is the model).

1. **Asked.** The needs replace what the agent asked for before and stand
   beside what the ticket and the playbook state. When this computer has them
   already, or no connected or offline computer does, the tool says so and
   nothing starts. A run moves at most five times.
2. **Prepared** (`preparing`). The best free computer is picked as dispatch
   would (`dispatch::elsewhere`), and one of its slots is kept
   (`expected_on`). Over the git transport it checks the branch out
   (`workspace.exec`, `prepare`). This may take 15 minutes; the tool answers
   `waiting` meanwhile and the agent can keep working.
3. **Ready.** The run's own worker gets `run.handoff` and agrees, and the tool
   tells the agent to end its turn. The worker stops a harness that has not
   ended after 60 seconds.
4. **Handed over.** The worker packs the commits since the base, a snapshot of
   what is uncommitted (without generated and ignored files) and the harness's
   session files, encrypts them, seals the key to every approved computer and
   sends the package to `PUT /api/worker/handoffs/{id}`
   (`apps/worker/src/handoff.rs`). The server keeps it in
   `DATA_DIR/handoffs` for seven days and cannot open it.
5. **Moved.** `workstream_grant::move_run` builds the new lease as a grant
   does, and `lease_fence::move_lease` commits it: the old lease ends as
   `moved`, the new one opens with the next epoch, and the run's needs change,
   together. The old computer's token stops working in that instant.
6. **Landed.** The lease's `handoff` tells the new computer where the package
   is. It checks the digest, restores the commits, the uncommitted changes and
   the session, and continues the conversation with a note on what moved and
   what did not. Its `run.progress` with `landed` records that.

A harness continues its own conversation where its adapter can carry the
session (`export_session` and `import_session`: Claude Code, Codex, OpenCode,
Grok, Antigravity). Any other starts a new session with the conversation so
far in `.autopilot/moved-conversation.txt`.

What goes wrong before step 5 rolls the switch back: the run carries on in the
same session and the agent is told why. That covers a computer that goes away
or restarts, a checkout that fails, a package over 256 MiB, and a deadline.
What goes wrong after it is an ordinary interruption, and every later lease of
the workstream carries the package until a computer that restored it finishes a
run, so the work is never behind the branch. Only a computer that was approved
when the run moved can open the package; the run waits for one.

Two runs that moved for the same needs, working in the same folders, make the
Project Lead propose a playbook `needs` rule for those folders
(`domain/need_rule_proposals.rs`), once.

`tests/env_switch.rs` drives two workers through a move, a refusal, a decline,
a cancelled run, a server restart in the middle and the proposal.

### A workstream run's lifecycle

- **The grant** (`domain/workstream_grant.rs`, a port of `claim_run`,
  `claim_candidate` and `grant`): the waits a candidate is refused for, the
  account's credential (`harness_credentials::lease_credential_for`), the
  workspace mode and its `workstream.workspace.chosen` event, the harness
  still being allowed (`assert_still_runnable`), the checkout (a fresh base,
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
  run as `fail_run` did (a missing design keeps its code).
- **Preparing a `mirror` workstream's repository** (`prepare_workstream`:
  the mirror, a fresh base and the branch with its fork point) runs in the
  background (`domain/workstream_prepare.rs`), once per workstream at a
  time, and wakes dispatch when the clone is done; a failure fails the
  queued runs with the clone's words and records
  `workstream.workspace.failed`. What a restart left unprepared resumes at
  start. `tests/parity_prepare.rs` holds a clone and a failed one to the
  TypeScript API's (`live/prepare`).
- **Events** (`domain/workstream_turns.rs`, a port of `on_event`): fenced,
  then stored with `store::append_workstream` before the worker's next frame
  is read, with the run's fetched base, the project MCP report and its
  `projects` hint, the checkpoint fold (`observe_checkpoint_event`) and the
  harness session row.
- **The completion** (`domain/run_completion.rs`, a port of `complete_run`):
  the lease is ended by the fence, so its git token stops working before the
  pushed ref is read; the pushed commit is fast-forwarded into the
  workstream's home (`integrate_pushed`), in a task of its own so the
  worker's heartbeats keep flowing. Then, in that task: a refused forge
  credential becomes the forge's reconnect note (`gitAuthFailure` on the
  plugin host, `forge.call` with `db`); a forge workspace's pushed head; who
  holds unpushed commits; the usage; a steering interrupt's partial work
  committed and fast-forwarded; a conflict fix checked against the fetched
  base (`check_merge`); the diff and the fast-forward; a usage-limit pause
  (`domain/usage_limit.rs`, `decide_run_pause`); the run row; the screenshot
  capture (the project's capture command run in the checkout through
  `workspace.exec` on the run's computer, `publish_run_image`); the
  completion event with its images, visual evidence and follow-ups; a
  repository switch or an investigation's hand-off (the workstream is
   archived, and its ticket started again through the board's start; the
   completion event's transaction marks the run with `start_owed`, and what the
   start leads to takes the mark away, so the signal loop's `start_owed_runs` repeats
   one that a stop of the server cut short; when the start fails, a card asks to
   start it, and its approval is stored before the start, which
   `start_owed_handoffs` repeats if it was cut short); the
  change request opened, or the open one pushed, on the forge
  (`workstream_lifecycle::auto_open_change`); the messages that waited for
  the run; and the chat's next pending message delivered
  (`chat_engine::turn_ended`). Afterwards the `runtime` hint, and dispatch
  wakes. The card that asks to commit past the file limit is stored with the
  ending itself.
- **What an ended run leaves.** Each step after a run's ending is a row that is
  stored with the ending and goes when the step is done, so a crash in between
  repeats the step instead of losing it. The signal loop looks for them at boot
  and every five seconds (`AUTOPILOT_SIGNAL_POLL_MS`), and leaves a workstream
  alone while this process is ending its run (`review_handoffs::Moving`):
  - `runs.start_owed`: the next workstream (`domain/owed_starts.rs`).
  - `review_handoffs`: a change that goes to a review agent.
  - `owed_steps` (`domain/owed_steps.rs`): opening or updating the change
    request of a run that goes to no review agent, and giving an
    investigation's findings to the discovery that waits for them. A step that
    fails waits 5 s, then twice as long each time, up to 5 min. A forge returns
    the change request it has for the branch, so opening it twice makes one.
    After eight failures discovery's ticket goes to a person.
  - `owed_messages` (`domain/owed_messages.rs`): messages that came while a run
    worked. Whether a message starts a run or waits is decided and stored
    under the workstream's lock (`workstream_messages::message_workstream`), so
    it cannot fall between a run's end and the next one, and two at once start
    one run. The next run takes all that wait, in the transaction that deletes
    the rows. A stop, and closing the work, holds them (`held`) until someone
    writes again. After a message that stops a run, nothing starts until the
    ending has kept that run's work (`lease_fence::STOPPING_RUNS`): its
    completion is taken up again after a restart, and a computer that is gone
    counts until its lease runs out. When the work goes on in a new workstream, the transaction
    that makes it moves them there, with the chat's queue (`move_to`).

  - an answer to a run's question (`domain/questions.rs`): the question is an
    approval with the action `agent_question`, and storing its answer sets
    `answerOwed` in its scope. The run that asked clears it when it reads the
    answer (`read_answer`). When that run is over, the end of the run or the
    signal loop makes the answer a message in `owed_messages`, in the transaction
    that clears it. Both hold the workstream's lock, so the work hears an answer
    once. A run that ends with an open question is not reported or reviewed: the
    delegation is handed on until the answer starts the next run. A stop, and
    closing the work, take the question back.

The steering interrupt flag (a run a steering message stopped keeps its
partial work) is a row, `run_steering_interrupts`, written by
`workstream_messages::stop_for_steering` and read and removed by the
completion. The hub reads it for the worker's `keepWork` when it relays the
`cancel-run` the stop sends (`WorkerHub::cancel_run`). While the row is
there, and the worker or the server still keeps that work, the stopped run
holds its chat (`turn_store::active_turn`), so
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

A message to a workstream's agent (`domain/workstream_messages.rs`:
`message_workstream` and `stop_for_steering`)
stores its images and the `user.message` (with an agent thread's `from` and
`agentThread`), then queues the message behind the active run, stops the run
for it, or starts the follow-up run (`tasks::prepare_continuation`). The
workstream chat's writes run in the chat engine (`chat_engine.rs`, with the
workstream handler): `chat.send`, `chat.stop` (a steer keeps the run's work,
a stop is `run.cancel`), `chat.pending.deliver`, a steering
`chat.pending.update`, the `workstream.message` command (a send without a
request key) and the boot's `resume_pending`. Discovery's answers, the CI
responder's message and an agent thread's question to a worker
(`agent_threads::ask_worker`) call it directly.
`tests/parity_last_paths.rs` drives a scripted worker through a workstream
chat (`live/workstream-chat`).

`workstream.message` with `to` goes to another agent of the workstream's group
(`domain/workstream_agents.rs`, every workstream that `workstream_links` reach),
named by its workstream, one of its runs or its turn. A reviewer or another
workflow node's turn takes no input while it runs, so `domain/step_messages.rs`
keeps the message in `owed_messages` under the step workstream's lock.
`node_turns::claim_turn` makes it part of the objective of a turn that starts.
A turn that completes while a message waits is queued again under the same id:
its answer is not used, its plugin is not told, and the next pass gets both the
message and the earlier answer. An interrupting message cancels the pass that
runs. A turn that fails or is stopped keeps the message in its objective, which
`repeat_turn` copies to the next try. A turn that is over refuses messages.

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
(`decide_integration`, a port of `decide_integration` with its tests), the
base fetched under the mirror lock, the change request read, pushed to and
read again until the forge has settled (`read_settled_change`: six readings, a
second apart, or `AUTOPILOT_CHANGE_SETTLE_MS`), merged through
`mergeChangeRequest` on the plugin host, the mirror's base fast-forwarded
(compare-and-swap) and the workstream recorded as integrated: the forge's
merged reading (`change.observed`, with the forge's `merged_state` from its
descriptor), `workstream.integrated`, the ticket moved to Done, `pr.merged`
delivered to the workflow and the checkouts released. A local repository
fast-forwards its mirror.

The change-request poller (`start_change_sync`): every `AUTOPILOT_CHANGE_SYNC_MS`
(30 s by default, 0 off) it reads each linked, unfinished change request
(`change_sync::read_change`) and syncs the ones the forge reports merged
(`reconcile_merged_change`); a repeated error is logged once.

#### The pull-request agent tools

The agent's `autopilot pr open` (`POST /api/agent/tools/open-change`,
`open-pull-request`, `open-pr`, `pr` and those names on
`POST /api/agent/tools`; `workstream_lifecycle::request_change`, a port of
`request_change`): the run token and the `pr.open` grant, the investigation
run's and an open discovery's refusals, an already open change request, the
forge's `detect`, the title, the reproduction proved against the ticket's
discovery (`discovery::prove_reproduction` over the contracts'
`reproduction_after_problem` and `reproduction_handoff`), and the
`tool.call` and `change.requested` events the completion reads to open the
change request (`open_change_for`, which pushes and calls
`createChangeRequest` on the plugin host).

`createChangeRequest` is idempotent in the GitHub and GitLab forges: when a
pull or merge request is already open for the branch, they return that one
instead of opening another. A request the agent opened itself during the run
(with `gh pr create`, say) is therefore adopted: the completion records it as
the workstream's change request, and later runs update it.

#### Resolving approvals

`approval.resolve` (`domain/approval_resolution.rs`: `resolve_approval`
and what it calls: `answer_discovery_access`, the investigation module's
`resolve_approval`,
`precheck_access_approval` and `resolve_access_approval`,
`append_approval_events`, `set_project_auto_approve` and
`release_pending_tool_approvals`). Every kind is handled: an execution approval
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

It answers what the TypeScript `resolve_approval` answered (`Ok(())` for
`{ ok: true }`, `Err` with its wording), so `chat.decide` and the board's
handlers call it. When a discovery answer arrives after its run ended, the
answer is sent to the workstream as the user's message
(`workstream.message`, "Messages to a workstream").

### A design turn's lifecycle

This server is the design turn source (`domain/design_agent.rs`, over
`domain/turn_store.rs`).

- **The grant**, when dispatch gives a computer a `design` turn: a closed design
  ticket fails it; the account through `check_harness_access_for` with the
  design surface's messages (`DESIGN_ACCESS`); a credential this runtime
  cannot open leaves it queued with its `waiting` reason and a `turn.status`
  row; then `claim_turn` (a new epoch, a run token for tool approvals), the
  billing and broker capability on the turn (`credential_broker::bill_turn`),
  the reviewer's images, the grounding pack's screenshots
  (`design_grounding.rs`, `deliver_design_grounding`), up to eight earlier
  images, the playbook and the scratch workspace. The hub sends the frame
  and announces the chat.
- **Heartbeats and events** are fenced against the row (`fence_turn`, which
  renews it); the agent stream is stored in the design chat and
  `run.progress` sets the turn's progress.
- **The completion** (`design_agent::complete`): the fence locks the turn's
  row until the turn is finished; the questions a turn stopped on
  (`design_artifact_errors.rs`, the port of `parse_harness_questions` with
  zod's issues read back into the same sentences) finish it waiting for
  answers; an artifact is repaired, validated and recorded by the stage
  engine (`design_stage.rs`, the port of `run_design_stage`) as a `harness-v2`
  version with its prototype link and grounding
  (`attach_grounding_to_artifact`); a Critique that needs no gate queues the
  Directions turn. Then dispatch runs.
- **The stage engine** (`design_stage.rs`) is the one every design command
  uses: the locks, the mode and pack checks, the design surface's
  harness (`harness_resolver::resolve_design_harness`, over the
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
keeps no copy in memory. Each step is one statement, or one transaction where
the table says so, and the row lock decides every race:

| Step | Statement | Where |
|---|---|---|
| Grant | insert the row, `active`, expiring in `LEASE_TTL` (60 s); the unique index `leases_one_active_idx` allows a run one `active` row, and an insert that meets one adds nothing (`on conflict do nothing`), so the grant leaves the run to its holder | `lease_fence::open_lease` |
| Fence and renew | `update … set expires_at = now() + ttl where id, run, epoch and runtime match and it is active and unexpired returning …`; no row means stale | `lease_fence.rs` |
| Complete | the same fence, also setting `completed`, before the pushed ref is read | `fence_lease_ending` |
| Move | in one transaction, `update … set status = 'moved' where id matches and it is active and unexpired`, then insert the next epoch's row on the other computer; no row updated means the run stays | `lease_fence::move_lease` |
| Expire | per lapsed lease one transaction, holding the workstream's lock: `update … set status = 'expired' where active and expired`, then the run's interruption. When that fails the lease stays `active` for the next round, and the other lapsed leases still end. A run that finished or has a newer lease is left alone | `lease_fence.rs` |
| Adopt, rebuild | renew a lease the reconnecting process still runs, or interrupt it: `update … set status = 'expired' where id matches and it is active`, and only the caller whose update moved the row interrupts the run | `lease_fence.rs` |
| Slots | count `active` rows per runtime | dispatch |
| Holder | read `active` rows | `WorkerHub::cancel_run` |
| Git token (`/api/git`) | read the `active` row whose `git->>'token'` it is | `domain/git_http.rs` |

A completion and an expiry cannot both win: the fence wants an unexpired
active row, the expiry an expired one; `tests/parity_runs.rs` races them and
requires exactly one to win. Adopt and the expiry loop can both find one
lapsed lease; whichever ends it interrupts the run, once
(`tests/lease_interrupt_once.rs`). Every interruption checks, under the
workstream's lock, that the run has not finished and has no later lease;
otherwise it writes nothing, because the projector turns `run.interrupted`
into `recovering` whatever the run's status is. A lapsed lease whose run had already
finished is marked `expired`.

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
  `resume_pending` runs at boot.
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

- **Dispatch** leases them when it is the `planning` source's turn on a
  computer (`planning_turns::claim`, a port of `lease` and `canvas_lease`): the
  account check, the credential for this runtime (a turn whose credential
  cannot travel here waits, `waiting` on the row), the claim on the
  `chat_turns` row, the harness session to resume, the memory selection, the
  project context and the turn brief (`domain/planning_context.rs`, a port
  of `read_context` and `planning-brief.ts`), the tool grants, billing and the
  broker capability, the project's MCPs and the canvas agent's forge
  checkout.
- **Lease messages** are fenced on the row (`turn_store::fence_turn`) and
  handled here (`planning_turns::handle`): events become the chat's rows
  (`agent_stream.rs`), and a completion ends the turn (`finish`), closes a
  breakout's settled refinement sessions, delivers the next pending message,
  continues an open breakout after an approval, answers an agent thread's
  question and wakes the asking chat, a PM's or the Head of Product's
  (`wakes::wake`). Expiry and the recovery at
  boot run here too. Steering a planning turn cancels it, which keeps
  nothing.
- **The PM's tools and the planning routes** (`domain/planning_tools.rs`,
  `planning_actions.rs`, `planning_refinement.rs`, `routes/planning.rs`):
  `POST /api/planning/tools` with every tool (`context` over
  `planning_context`, `plan`, `focus`, `note` through `pm_notes.rs` and the
  lexical router `note_routing.rs`, `memory` with `memory::assess`,
  `config`, `initiative`, `refine`, `ask`, `action`), applying and
  dismissing an action (`apply_action`: tickets, worker starts, workstreams,
  repositories, applications and MCPs, each through its command,
  `board_start::execute_command`; applications serialize in this process
  and the row's `applying` claim keeps one from being applied twice),
  refinement sessions and breakouts, the decision routes, and the
  `messages` and `stop` aliases of `chat.send` and `chat.stop`. Asking
  (`agent_threads::ask`) starts a PM's answering turn; a worker's follow-up
  run is `workstream_messages::message_workstream` with the thread on the
  message.
- **A worker's answer** (`agent_threads::run_over`): the run a question was
  started for (or the first run started after it was asked) answers it with its
  last agent message, or fails it with why the run ended, in the transaction
  that records the ending. Then `run_ended`, which listens on the stream
  channel, starts the asking PM's or Head of Product's next turn at once
  (`wakes::wake`; without that signal `wakes::run` starts it) and hands over the worker's next waiting question as a follow-up run
  (`answerer_free`). `keep_delivering` answers at boot what an older server left
  open, and every minute hands over questions whose worker is free.
- **Delegations and their reports** (`domain/delegations.rs`): work that a PM,
  a run or an MCP client hands over is a row in `delegations` with who asked,
  written with the claim of the planning action or with the start itself, under
  a request key. `store::append_workstream_at`, which every workstream event
  goes through, calls `follow`: a start takes the workstream's delegation up,
  and `run.completed`, `run.failed`, `run.stalled`, a `run.paused` that does not
  continue by itself or
  `run.cancelled` of that run writes the row in `agent_reports` (one per
  delegation and episode) and the `pm.report` line in the delegator's chat, in
  the transaction that records the ending. **An ending that must not be reported
  calls `hand_on` in that same transaction**, as a switch of repository, an
  investigation that hands over to engineering and a steer whose message waits
  do; whoever hands on calls `not_handed_on` when the next run does not start.
  `recover` reports at boot what was left without a next run, owes no start
  (`runs.start_owed`) and has no message or question that starts one
  (`owed_messages::GOES_ON`).
  `GET /api/projects/{id}/delegations` and the tool `list_reports` read them. The models are in
  [`verification/delegation`](../verification/delegation/README.md).
- **Updates about work that goes on** (`domain/work_updates.rs`): `ap report
  --update`, the `workstream.report` command and a breakout's `updates` route
  each write a row in `agent_updates`. So does `report_update` from a review or
  discovery turn (about the work it judges) and from a breakout's own agent
  (`planning_refinement::update_from_agent`). The one for a workstream goes to the chat
  of its newest delegation (`HANDED_OVER_BY`), or to the project's PM when no
  chat asked for the work, together with its `pm.report` line. It touches
  neither the delegation's episode nor its `ended_at`. `wakes.rs` treats a row
  like a report: it wakes the chat, and the turn that completes with it handles
  it. A breakout's `return` writes its last one (`closing`).
- **The review of finished work** (`domain/review_handoffs.rs`): when the
  workflow sends a finished run's change to the review agent (`rounds_for`),
  `complete_run` calls `begin` in the ending's transaction: the delegation is
  handed on instead of reported, and a row in `review_handoffs` holds it. Its
  stage goes `opening` (the change request is opened, which queues the review),
  `reviewing`, and `returning` (the comments go to the engineer) or one of the
  ends. The run that takes the comments up closes the row as `returned` in the
  transaction that queues it, and its own ending opens the row of the next round.
  `decide` stores a verdict and writes the one report (`approved`,
  `out_of_rounds`, `needs_person`) in one transaction. An approval of a high-risk
  change, or one without running the app, ends as `needs_person`
  (`person_decides`). A report for a person quotes the
  rounds before it, clipped (`with_rounds`); `latest` has them in full. Only the turn on the row
  can decide, so the verdict of a review that was replaced does nothing. Every 3
  seconds `run` takes up a step that no task of this process is on (`Moving`), so
  a restart loses none; a step that keeps failing for 10 minutes goes to a person.
  After its report the change is the user's (`domain/person_review.rs`,
  `workstream.review`): an approval of the commit they read, or comments for the
  engineer. The forge gets the review first
  (`apps/server/src/plugins/forge_review.rs`; a hidden key in its text makes a
  repeat find the one that is there), so one it refuses changes nothing. Then one transaction stores the decision (`person_reviews`),
  the stage, and a new episode of the delegation: an approval ends it as
  `approved`, comments leave it open and go through `returning` like the review
  agent's, and the rounds start over. The review log keeps a person's approval
  when CI reports later, and never merges on it.
  A review turn that fails starts again, at most three times a round, not
  counting restarts, and one that hit a usage limit goes to a person. A delegation in review has no run, so a query for
  delegated work that never started uses `UNSTARTED`, which leaves it out.
  A project without the node, a forge or a changed branch reports `done` as
  before.
- **What waits while delegated work goes on**: `follow` also keeps an
  `approval.requested`, and a `change.failed` outside a review, in
  `agent_notices` for the chat that delegated the work.
- **What waits on the user** (`domain/pending.rs`): `GET /api/pending` reads it
  from the rows that hold it, each a `Source` with one query for what waits and
  one for what the user handled: `approvals`, `planning_actions`,
  `configuration_requests`, `attention_items`, `review_handoffs` whose change
  is the user's to merge or decide on (`AWAITS_THE_USER`) and the gates of a design review. There is no
  table of pending items to keep in step. The oldest comes first, then the
  smallest id, and the voice assistant lists the same items.
  An item carries what its page decides on: `approval` (the action and its
  scope), `proposal` (the project manager's action) or `setting`.
  `GET /api/pending/handled` has only what the user decided, so **a new way to
  settle one of these must record who did it**: `resolved_by` or `decided_by`
  holds the actor, `local-user` in the app and `voice` by voice. An attention
  item that ends is moved to `resolved_attention_items` with the actor of the
  event that ended it (`projector::Cause`); one that goes on keeps its age. A
  reviewed change stops waiting through `review_handoffs::release`.
  A failure is the project manager's first: `wakes::with_the_project_manager`
  leaves it out until the report of it is handled and it is still there, or no
  turn comes for it. A workstream's view marks such a failure
  `withProjectManager`, and the native app leaves it out of the Dock badge, the
  notifications and what it tells the voice assistant.
- **What may be merged**: an approval holds for one commit, the
  `reviewed_head` of its handoff. A `ready_to_merge` offers `merge` only while
  the forge's head (`pr_status`) is that commit, and `workstream.integrate`
  passes it to `integrate`, which reads the head again, refuses any other, and
  pushes nothing the review did not read. The review plugin reads the change
  again before it records an approval, so a reading from before the last push
  does not count against it.
- **Hints about what waits**: triggers on the tables of the feed's sources send
  the `pending` hint, and others the `activity` hint, so a new write needs no
  call; a new source needs a trigger. What decides whose a failure is (its report, the
  turns that take it, `chat_wakes`, the autonomy) has triggers of its own, which
  send the workstream's view again too.
- **What a project manager is doing** (`domain/project_activity.rs`): the
  `activity` of a project's view, the first that holds of its chat's running
  turn, its open delegations, the oldest thing that waits on the user, and the
  headline of its open initiative.
- **Waking a chat** (`domain/wakes.rs`): news is a report in `agent_reports` with
  a chat and no `handled_at` whose episode is still the current one, a notice in
  `agent_notices` that still holds (an approval nobody gave yet), or an
  answered question without `delivered_at`. Every 2 seconds `run` reads from the
  database which free chats have news and queues a turn for them, so nothing
  depends on a signal that a restart loses. The lease of any turn takes all of
  its chat's news (`take` notes the turn on it, and the prompt lists the
  reports), and the transaction that ends the turn decides (`settle`): completed
  handles it, failed leaves it for another try with a growing pause
  (`chat_wakes`), stopped by the user keeps it for the chat's next turn. A new
  kind of news has to join the `NEWS` query.
- **Upkeep of runs** (`WorkerHub::run_upkeep`, every 10 seconds):
  `usage_limit::continue_paused_runs` starts the next run of a paused one whose
  limit reset, or reports that it waits for the user, and
  `lease_fence::park_stuck` parks a run whose lease is over an hour old and that
  did nothing new for an hour. Repeating an event with the same content is not
  new, and neither is thinking. `node_turns::end_stuck` ends a review turn by
  the same measure; the run's deadline does not apply to work in review, whose
  run has ended.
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
- **Dispatch** leases them when it is the `supervisor` source's turn on a
  computer (`supervisor_turns::claim`): the account (a turn's own, else the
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
`src/plugins`). An installed plugin's is a WebAssembly component
(`"runtime": "wasm"`) in a runner process of its own; a JavaScript server
half no longer runs, and its plugin fails to start with a message saying to
rebuild it as WebAssembly. The host is this server (`src/plugin_host`): it
starts the plugin processes, decides which plugins are in effect, calls them
and publishes what they provide.

```
autopilot-server (Rust) ── plugin_host ──┬─► built-in plugins (src/plugins)
  decides what is in effect,             │     native Rust, in this process
  publishes plugin_runtime,              │
  runs plugin.* commands,                │
  calls forges, trackers, tools,         └─► one autopilot-plugin-runner per installed plugin
  workflow and turn handlers                  a WebAssembly component, fresh per call,
                                              empty environment, its own storage
```

**The protocol.** A runner is started with an IPC channel on fd 3
(`NODE_CHANNEL_FD`, the framing `child_process.fork` set up, kept from when
plugins ran in Node) and frames each message as a line of JSON:
`{ kind: "request", id, method, params }` either way, answered by
`{ kind: "response", id, result }` or `{ …, error }`, plus `{ kind: "log" }`.
The Rust side is `plugin_host::process::PluginProcess`.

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

**Built-in plugins** are trusted: they are this server's own code and reach
what it does (the database, the environment, the network).

**Capabilities.** A native plugin's forge (`NativePlugin::forges`, a
`NativeForge`) answers `PluginHost::forge_call`; a method a forge lacks fails
as `It has no <method>`, and a native forge's CI refusal carries `CiError`.
Shared forge rules live in `domain/providers.rs` (slugs, `unified_patch`,
`ref_path`, `push_branch`) and `domain/forge_ci.rs` (CI statuses, limits,
`merge_runs`). Trackers likewise: a `NativeTracker` (`NativePlugin::trackers`)
answers `tracker_call` (with `{ result, notified }` when the caller asks to be
notified), takes its place in `tracker_for_task` in registration order, and
has its connections' views published by this server
(`project_integrations::publish_native_views`: the tracker's `view`, its
`auth` from the row's status, `auth_changes_at` for a token that will
expire, and `with_shared_credential` for a credential kept outside the row,
as GitHub's shared account is); the sync rules every tracker shares (the
ticket written to `project_tasks`, push or pull, the status, the per-project
and background passes, the claim) are `domain/tracker_sync.rs`.
A tracker's ticket images go through `domain/ticket_images.rs`.
Installed plugins have their own narrower methods (`tool`, `tracker.list`,
`workflow.event`, `turns.result`). An installed plugin's tracker only lists
tickets; this server syncs them (`plugin_host::installed_tracker`: the
tickets checked and capped, then imported into the backlog or updated in
place, the connection's status written, and its view published by
`project_integrations::publish_installed_views`).

**Reloads.** `PluginHost::reload` lists the installed plugins, takes those
in effect (`active_plugins`), runs `setup` for each with a server half
(built-in: its definitions and its `NativePlugin` workflow bindings from
this server; installed: its own process, reused while version, folder and
entry match), refuses a plugin as a whole when its
harness clashes or its registrations need a permission its manifest does not
ask for (`agents:extend`, `tasks:write`, `worker:execute` with a `worker`
entry), then swaps everything in at once: the tool library (`domain::tools::register_plugin_tools`),
`plugin_runtime` (`PluginsInEffect`) and each connection's published view. An installed harness
plugin's folder is packaged (`source::read_plugin_files`) and sent to every
approved worker (`WorkerHub::set_worker_plugins`), and with its `hello`. A
plugin turned off has its process stopped; one uninstalled also loses its
storage. One reload runs at a time.

**Crashes.** A call that is not answered in time (15 s for `setup`, 60 s for
a call) kills the process; an exit fails every call in flight with the
reason (`The plugin's process stopped (exit code 1)`). The next call starts
it again, `setup` first. A plugin that fails to start is `failed` with its error in
`plugin_runtime`; the others are unaffected.

**Routes.** A plugin's HTTP routes are this server's own (`/api/hooks/ci`
in `src/routes/ci_hook.rs`, `/api/canvas/*` in `src/routes/canvas.rs`, the
GitHub plugin's OAuth, repository, bug report and release routes in
`src/routes/github.rs`), each answering 404 while its plugin is off.

**What a plugin may reach.** An installed plugin reaches its folder, its
storage, the requests above and the hosts its manifest lists; a built-in
plugin reaches what this server can. Secrets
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
tool library rows, first recorded from the TypeScript runtime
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
A release is carried out by the release agent (`domain/releases.rs`):
`release.start` (the Release button) and an `environment.release` that
passes its guard start a `release` workstream in the environment's
repository, whose brief carries the project's release runbook (the
playbook's `release` entry), every environment's tracked deployment status
and the ledger's blockers. Without a runbook nothing starts (and a guarded
release is recorded as failed). The run holds `release.report`
(`POST /api/agent/tools/release`, `autopilot tool release.report`) instead
of the pull-request, discovery and playbook tools, and its checkout is
read-only: nothing it leaves is committed or pushed. Each check, runbook
step and the outcome lands in the release's `steps`; the status is read
before the agent starts and read again, fresh, after its outcome. A running
release whose workstream has no live run left is failed on the next ledger
read. A declare, a release start and each report send `board`.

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
  forge, then `sealed_forge_access` (`PluginHost::sealed_forge_access`: the
  forge's `gitEnv` sealed to the device's key with the contracts'
  `seal_forge_git_access`). A forge reports whether it has a repository
  catalog (`repositories` in its descriptor).
- **`task.create`, `task.retry`** (`domain/tasks.rs`): the routing policy
  (`routing::resolve_policy_route`), the fresh workstream turn of the
  harness resolver with its fallback order, `resolve_harness_account` and
  `check_harness_access` (`domain/harness_resolver.rs`), Jev's model choice
  (`jev_routing::choose_model_with_jev`), the ticket's and the project's
  worker choice (`task_worker.rs`), attachments, the application's
  repository (`applications.rs`), the execution approval, and on a retry the
  parked, paused and superseded runs. A ticket's work link and images come
  from its tracker: `tracker.call workLink`, and `ticketImages`. The run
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
`deliver_workflow_event`): the project's stored workflow, the contracts'
`route_workflow_event` (each delivery carries its `from` and `to` nodes),
then for each delivery

1. the built-in handlers: the Design and Canvas containers'
   `design.requested` (`design_tickets::ensure_design_ticket`, on the
   caller's transaction when it has one, so a refinement that asks for a
   design ticket rolls back with it), Engineering's `ticket.ready` (a
   package discovery judged ready, or a red default branch opening a ticket
   and releasing its approval) and `ci.failed` (`domain/ci_responder.rs`, a
   port of `handle_branch_failed` with `branch_fix_message` and `redact_secrets`:
   the engineer is told in its workstream), and Planning's
   `work.state_changed` (a split creates the packages; a block asks the user
   through the planning service);
2. every plugin handler subscribed to that container and event, through
   `PluginHost::workflow_event`: a built-in's in this process
   (`plugins::native`), an installed plugin's in its own process. The host keeps each plugin's
   `(container, event)` bindings from its `setup`.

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

- **The start** (`domain/board_start.rs`: `auto_start`,
  `start_project_task` and `capacity_refusal`): the
  active-work guard, `ticket.ready` at the workflow's entry and
  `discovery_gate`, the design and discovery blocks
  (`project_task_start.rs`), the agent slots (`dispatch::capacity_refusal`:
  each leasing connection's `leases` rows and turns, plus the queued runs
  and chat turns its harnesses run), the tracker's automatic-start setting
  and claim (`PluginHost::tracker_for_task`, then `tracker_call` `parseConfig`,
  `autoStart` and `claim` with `notify`), `tasks::create_task`, the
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
  blockers name (`discovery_requests.rs`, a port of `request_for_ticket` with
  the planning service's flows: the configuration request and the
  add-repository proposal). Archiving the discovery workstream after a
  decision is `workstream_lifecycle::archive`.
- **Node turns** (`domain/node_turns.rs`): dispatch selects the oldest
  queued `node_turns` row a plugin in effect handles
  (`PluginHost::handles_turns`) and counts running ones against the slot;
  the server leases it (`node_turns::claim_turn`: the
  account through `check_harness_access`, the credential for this runtime or
  the turn's `waiting` reason, the claim, the billing and broker capability
  through `credential_broker::bill_turn` on its `node_turns` row, the chat
  with the plugin's instructions, the harness session to resume, the
  project's MCPs and the scratch workspace; a `git-worktree` turn on a
  workstream gets its own branch, `<plugin>/<turn>` (`review/<turn>`) from the workstream's
  branch, in its own worktree, recorded with the commit it started from and
  the head it pushed on the row and handed to the plugin as `checkout`),
  fences node lease messages,
  renews on a heartbeat, keeps a `session.started`, finishes the turn and
  hands its result to the plugin (`turns.result` on the plugin host),
  expires lapsed turns and ends interrupted ones at boot. No chat surface
  names a node turn, so none is cancelled from a chat.
- **What discovery reads** (`apps/server/src/plugins/discovery.rs`,
  `apps/server/src/plugins/discovery_context.rs`): a review or discovery turn carries its own
  tool token (`node_turns::holds_token`). With it the agent names its steps and
  sends updates (`mcp_access::Holder::Turn`, which reaches no other tool). Under
  guardrails each call is also decided by the control plane: it runs builds, tests, inspection and local servers, and only
  the restricted operations in `docs/agent-permissions.md` (for a read-only
  run also git and `gh` writes) are refused, each naming its rule. A discovery turn gets every
  repository checked out, the first repository's forge credential in its
  harness environment for `gh`, and the project's state from the control
  plane in its objective (the playbook, the ticket and its earlier discovery,
  other open tickets, workstreams with their latest run, the computers).
  Facts only a running computer shows are listed under `investigations`:
  the plugin starts one read-only investigation workstream
  (`agent_threads::investigation_task`), keeps the ticket `discovering`
  linked to it, and when its run ends (`run_completion` calls
  `discovery::investigation_ended`) queues discovery again with the report.
  After two rounds, what is still unsettled is named in `couldNotInspect`.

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
(merging the config, as `merge_integration_config`) and publishes that row's
view before answering with it. Deleting writes the row only. A sync
(`project.integration.sync`, `POST
/api/projects/:id/integrations/:integrationId/sync`) dispatches the
project's connections by provider (`syncProject` with `notify`),
and the poll (`AUTOPILOT_TRACKER_SYNC_MS`, else `AUTOPILOT_LINEAR_SYNC_MS`,
15 s by default, 0 off) runs each tracker's `syncAll`, then sends `board`
once when any connection synced. The trackers write their rows, statuses and
published views themselves (an installed plugin's tracker through
`plugin_host::installed_tracker`). Each command sends the
`projects` and `board` hints.

`tests/parity_integrations.rs` holds the integrations to the TypeScript
answers: saves and their refusals (an unknown provider, the tracker's own
config error, a name already taken), the rows and published views, syncs
against a stub GitHub API (the real GitHub Issues tracker through its
`apiBaseUrl`) with the requests it received, a refused credential, the sync
route, deletes, a built-in plugin's routes on, off and on again (with the
operator check), and the forge
credential renewal's refusals. Its `mcp-oauth` group holds the OAuth MCP
sign-in (`domain/mcp_oauth.rs`: discovery, dynamic registration, PKCE, the
callback's code exchange) against a stub authorization server.

## What is left

1. **Harnesses defined by an installed plugin** are passed to the built-in
   host, but the harness registry reads built-in plugins only
   (`plugins::harnesses_in_effect`).
2. **The canvas capture tool** (`design_grounding::render_screen`) does not
   try the calling workstream's own checkout: the canvas agent runs in a
   planning conversation, which has none.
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
- **Work whose next run waits** is not archived: a message that stopped a run
  without a change request archived the work it went on with.

## Settings

| Variable | Meaning |
|---|---|
| `PORT`, `AUTOPILOT_HOST`, `DATA_DIR`, `DATABASE_URL`, `AUTOPILOT_API_TOKEN`, `AUTOPILOT_WORKER_TOKEN`, `AUTOPILOT_API_URL` | The port, bind address, data directory, database and tokens. |
| `AUTOPILOT_DB_RECOVERY=1` | Start the embedded engine with damaged pages zeroed. |
| `AUTOPILOT_PLUGIN_RUNNER` | The `autopilot-plugin-runner` that runs installed plugins (default: beside this server). |
| `AUTOPILOT_REPO_ROOT` | The checkout whose `.env` is loaded in development (default: found from the working directory or the binary). |
| `AUTOPILOT_MAX_CONCURRENT_RUNS` | The deployment's default agents per computer. |
| `AUTOPILOT_CHANGE_SYNC_MS`, `AUTOPILOT_CHANGE_SETTLE_MS` | The change-request poll (30 s, 0 off) and how long an integration waits for the forge to settle. |
| `AUTOPILOT_TRACKER_SYNC_MS` (`AUTOPILOT_LINEAR_SYNC_MS`) | The tracker poll (15 s, 0 off). |
| `CI_RESPONDER_POLL_MS` | The built-in CI responder's backup poll of watched default branches, in milliseconds (15 minutes by default, 0 off). |

`AUTOPILOT_WORKER_HUB`, `AUTOPILOT_STREAM`, `AUTOPILOT_PLUGIN_HOST`,
`AUTOPILOT_LEGACY`, `AUTOPILOT_LEGACY_API_URL` and
`AUTOPILOT_LEGACY_API_PORT` chose between the two sides during the move;
they are ignored now, with a line in the log saying so.
