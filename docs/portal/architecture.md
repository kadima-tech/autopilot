# System overview

Autopilot is a single control plane with a pool of workers. The control plane
owns every durable fact: projects, tickets, workstreams, runs, leases,
approvals and the event log. A worker owns nothing durable; it leases one turn
at a time, runs a harness in a git worktree and reports back. The native app
renders what the control plane says and changes it only through commands.

## The processes

```text
┌───────────────────────────────────────────────────────────────┐
│ Native app  apps/native  (only client; GPUI, Rust)             │
│  host window + one plugin crate per view                       │
└──────────────┬────────────────────────────────────────────────┘
               │ HTTP: /api/commands, /api/snapshot, reads
               │ SSE:  /api/stream
┌──────────────▼────────────────────────────────────────────────┐
│ Control plane  (one port)                                     │
│  autopilot-server  apps/server   Rust: ported routes, the DB  │
│        │ forwards everything else, byte for byte              │
│  TypeScript API    apps/api      Fastify: commands, events,   │
│                                  worker hub, plugin runtime   │
└──────┬─────────────────────────────────────┬──────────────────┘
       │ SQL                                 │ JSON over WebSocket /api/worker
┌──────▼──────────────┐              ┌───────▼──────────────────────────┐
│ PGlite (embedded)   │              │ autopilot-worker  apps/worker     │
│ or Postgres         │              │  on each computer: leases turns,  │
│ events, runs, leases│              │  worktrees, harness adapters      │
└─────────────────────┘              └───────┬──────────────────────────┘
                                             │ spawn, stdout, signals
                                     ┌───────▼─────────┐
                                     │ harness CLIs    │
                                     └─────────────────┘
```

- **The control plane** is moving from TypeScript to Rust one route group at a
  time. `autopilot-server` owns the port and the database, answers the routes
  ported so far and supervises the TypeScript API as a child process on a
  loopback port, forwarding every other request to it unchanged. Clients
  cannot tell which side answered. Which routes are where is in the
  [route reference](reference/api-routes.md); how the move works is in
  [The Rust control plane](../server.md).
- **The worker** connects out to the control plane, so a computer behind NAT
  can be one. It reports which harnesses it finds, takes leases, prepares a
  worktree (from a mirror on the same disk, or over git smart HTTP at
  `/api/git/*` with the lease's token), runs the harness, commits, and streams
  events back. Its workspaces are encrypted at rest
  ([Worker encryption](../worker-encryption.md)).
- **The native app** holds the snapshot and the stream and draws views. Every
  view is a plugin; the host window knows none of them by type.

## How a message becomes a run

The path a message in a workstream takes, with the code that handles each
step:

1. **Command.** The app posts `workstream.message` to `POST /api/commands`.
   The payload is parsed by its schema in `CommandPayloads`; the Rust server
   forwards the type to the TypeScript API, where `CommandService` hands it to
   the `ChatEngine`.
2. **Record.** `messageWorkstream` appends a `user.message` event. If no run is
   active, `startContinuation` resolves the harness, model and account (the
   project's routing and the harness accounts in effect) and inserts the next
   task and run, emitting `task.created`, `routing.decided` and `run.queued`.
   A risky continuation asks for approval instead.
3. **Project.** `EventStore` appends events in one transaction;
   `refreshWorkstream` folds a workstream's events into its read model
   (status, attention) and the change is announced on the stream.
4. **Lease.** `WorkerHub` wakes on `run.queued`. A turn source
   (`WorkstreamTurnSource` for workstream runs; planning, design and other
   chats have their own) claims the oldest runnable run for a worker that
   offers the right harness, prepares the worktree and sends a fenced lease
   over the worker's WebSocket.
5. **Run.** The worker's `run_chat_lease` drives the harness through its
   `WorkerHarness` adapter, streams events back, and commits the result in the
   worktree (`finalize_run` in the kit).
6. **Complete.** `completeRun` records the result, updates the branch, opens or
   updates the pull request when the project delivers that way, and projects
   the workstream again. Open apps see the new events and status on
   `/api/stream`.

## Where the truth lives

| Fact | Owner |
| --- | --- |
| What happened (messages, runs, approvals, results) | The `events` table, append-only. Workstream views are rebuilt from it. |
| Current rows (projects, tickets, runs, leases, accounts) | The database the Rust server owns, shared with the TypeScript API. The schema is still applied by the TypeScript API at start. |
| Repositories and worktrees | The control plane's `DATA_DIR` (mirrors), and each worker's encrypted workspace. |
| Which plugins are installed and how the app is laid out | The control plane (`plugins` and `workspace_layouts` tables), so every client opens with the same setup. |
| A window's selection, open tab, scroll | The native app's local state file. Never domain data. |
| Harness credentials | The vault, encrypted per install and delivered only to approved runtimes. |

## Contracts

Everything that crosses a process boundary is defined once per language in
the contracts: `packages/contracts` (TypeScript, the source) and
`crates/contracts` (Rust, used by the server, the worker and the native app).
Generated fixtures hold the two to the same verdicts, constants and prompts,
and a contract change changes both in the same commit. Worker messages
(`ControlToWorker`, `WorkerToControl`), command payloads, chat parts and
harness definitions are all there.

## Extension points are registries

The core never names an integration. It reaches each kind of extension
through a registry that the plugins in effect fill:

| Extension | Registry | Filled by |
| --- | --- | --- |
| Trackers (Linear, GitHub Issues) | `TrackerDriver` list in `apps/api/src/domain/trackers.ts` | Server plugins |
| Forges (GitHub, GitLab, local) | Providers in `apps/api/src/domain/providers` | Built-in server plugins |
| Harnesses | `HARNESS_DEFINITIONS` (`setHarnessDefinitions`) on the control plane; `apps/worker/src/registry.rs` on the worker | Harness plugins, both halves |
| Agent tools | The tool library (`/api/tools`) | Server plugins and the core's own tools |
| Views, tabs, commands, widgets, panels | The native plugin registry, arranged by the server-owned layout (`resolveLayout`) | Native plugin crates |

Turning a plugin off removes what it provided from every registry without a
restart. That is why the rule "shared code names no harness, tracker or
forge" is enforced by tests rather than left to review. See
[Plugin architecture](../architecture/06-plugin-architecture.md).

## Read further

- [Components](reference/components.md): every crate, package and plugin, with
  what it is for.
- [The Rust control plane](../server.md): the move from TypeScript, the
  database, the stream bridge, and how to port a route.
- [Plugin architecture](../architecture/06-plugin-architecture.md): the plugin
  model, trust levels and the native client.
- [Environment access](../architecture/07-environment-access.md) and
  [GitHub access for workers](../github-access.md): what a run may reach and
  how it asks for more.
- [Deployment](../deployment.md): running the control plane and workers as
  containers.
- Background, not checked by `pnpm docs:check`:
  [Current architecture assessment](../architecture/05-current-architecture.md),
  a point-in-time review with line-level citations.
