# Maintenance

## Maintenance Log

### 2026-12-02 — Workstream reads, attachments and the debug reads moved to the Rust server

- **Moved, recorded from TypeScript (`PARITY_RECORD_GROUPS=workstream-views,attachments,debug-reads`), then deleted there:** `GET /api/workstreams`, `…/:id`, `GET /api/attachments/:id`, `GET /api/debug/leases`, `…/runs/:id`, `…/projection/:id`. Groups live in `tests/parity_workstreams.rs`. The views are in `domain/views.rs`, attachments in `domain/attachments.rs`.
- **Shared:** `db::node_row` reads a `select *` row as node-postgres returned it (`bigint`/`numeric` as text, timestamps ISO); `schema::json_number` in the contracts replaces the server's private copy in `harness_profiles`.
- **Stayed TypeScript:** task snapshot (board read model plus the design-review migration), verify steps/status, step runs, investigation watches, debug memory, updates, the Conductor import, design reviews. See the Status table in `docs/server.md`.
- **Sandbox note:** the parity tests need the TypeScript child to reach the embedded database's unix socket; in a sandboxed agent shell that connect fails with `ENOENT`, so run them unsandboxed.
### 2026-12-02 — Appending workstream events with their projection moved to the Rust server

- **Moved:** `domain::store::append_workstream` parses (`Schema::parse` of the event's contract) and caps each event, takes the TypeScript `EventStore`'s advisory lock (`pg_advisory_xact_lock(hashtextextended(id, 0))`), inserts, refreshes the projection (`domain/projector.rs`, a port of `project`, `attentionId` and the projection write) and announces everything in the caller's transaction. `append_chat` for the workstream surface now goes through it.
- **Stream bridge:** new pointers `{ kind: "event", seq }` and `{ kind: "workstream", workstreamId }` (both contracts); `stream-bridge.ts` reads them back (`EventStore.publishStoredEvent`, `publishStoredWorkstream`) and emits what the store's own append emits, so the worker hub, PM reports and agent threads see Rust's rows too.
- **Proved:** `tests/parity_workstream_events.rs` appends three scenarios covering every event type the projector reads through both languages, one step at a time, and compares the workstream columns, run statuses, attention items (ids checked against each language's sha1) and stored events; it also shows a TypeScript append waiting on a lock Rust holds, and the `/api/stream` messages.
- **Moved with it, recorded from TypeScript, then deleted there:** `POST /api/workstreams/:id/unarchive` and `workstream.unarchive` (group `workstream-unarchive`), `POST /api/access-grants/:id/credential` and `…/steps/:stepId/complete` (group `access-grant-setup`, with `completeSetupStep` and `storeAccessCredential`; the TypeScript access tests now write those rows in SQL and settle with `verifySetup`).
- **Stayed TypeScript:** archiving (cancels runs through the worker hub, releases checkouts, closes the forge change), `approval.resolve` (queues or cancels runs, answers through the chat engine or investigations, releases other approvals), `workstream.unpushed.discard` (wakes the in-memory worker hub), the projector itself for TypeScript's appends and the boot rebuild.
- **Shared:** the unpushed-commit attention wording moved from `forge-workspace.ts` to `packages/contracts/src/workstream-attention.ts` with its Rust port and vectors (`fixtures/workstream-attention.json`, also covering `discoveryAttention`); the three copies of "a JS number as JSON" became `js::number_value`.
### 2026-12-02 — The forge and tracker registries are published for Rust; the project views moved to the Rust server

- **Registries published, not ported:** the plugin runtime's `plugin_runtime` record (`PluginsInEffect`) now also carries the trackers in effect (provider, label) and the forges (id, label, `remoteHostsContaining`). A forge's `matchesRemote` function became that data (GitHub `["github"]`, GitLab `["gitlab"]`; the test fakes changed with it), so Rust resolves a remote exactly as `providerForRemote` does. What a tracker computes for one connection (public config, `configured`, auth, and when auth flips on its own, as an OAuth token expiring: `authChangesAt`) is stored on the row as `project_integrations.published` (`PublishedIntegration`, never a secret) by `publishIntegrationViews`, called on every reload and after every write to a connection or the shared GitHub account (save, status marks, Linear and GitHub sync writes, OAuth, account save/patch/adoption). New column via migration.
- **Moved, recorded from TypeScript, then deleted there:** `GET /api/projects`, `GET /api/projects/:id`, `GET /api/projects/:id/integrations` (new `tests/parity_projects.rs`, groups `projects` and `project-reorder`). `project.reorder` runs in Rust and sends the `projects` hint through the stream bridge; its TypeScript case stays for in-process callers, as does `listProjectViews` (commands answering with a project, planning, MCP, the snapshot).
- **Not moved:** the board (`GET /api/project-tasks*`) needs each tracker's `ticket()` rules for `delivery` (not yet published), the harness resolver and the design-review migration on read; `GET /api/providers` and `GET /api/forges/repository-owners` probe forges over the network.
- **Verified:** parity groups recorded from TypeScript and equal in Rust; a changed 404 message fails at its step; `cargo test`/clippy for server and contracts; `apps/api` tests (one PGlite wasm crash in `ci-observation.test.ts` under load, passes alone); `tsc`; contracts tests; docs generate/check.

### 2026-12-02 — The capture tray and the design-gate skip moved to the Rust server

- **Moved, recorded from TypeScript, then deleted there:** `GET /api/note-captures` and `…/:id` (with `NoteCaptureService.list` and `MAX_NOTE_CAPTURES`, which only that route used, and the routes' `noteCaptures` dependency). `note.capture.ack` and `projectTask.skipDesign` run in Rust; their TypeScript cases stay for in-process callers. Groups `note-captures` and `project-task-commands`; the stream check sees the skip's `board` and `projects` hints.
- **Shared:** a capture and a note read their routing columns through one `note_capture::routing_info`.
- **Not moved:** the board read model (`GET /api/project-tasks`, `…/:id`) needs the tracker registry (each ticket's `delivery` reads the integrations through the Linear/GitHub/GitLab drivers), the harness resolver (each ticket's `worker`) and runs the legacy design-review migration on read. Other ticket commands start runs, dispatch workflow events, or answer with that read model; `initiative.edit` brings the whole initiative module and moves best with its read route.
- **Found, not fixed here:** the `memory` and `memory-writes` parity groups fail on main: the fixtures hold `<date>` in citations, while the live answer masks the `citation` key to `<generated>`.
- **Verified:** `cargo test -p autopilot-server` (only the memory groups above fail; a changed capture or skip message fails at its step), clippy; `tsc -p apps/api`; the API's node tests for note capture, design tickets and the suites that build the routes (83 pass).
### 2026-12-02 — Environment access grant reads and revoke moved to the Rust server

- **Moved, recorded from TypeScript (`PARITY_RECORD_GROUPS=access-grants`), then deleted there:** `GET /api/access-grants`, `GET /api/access-inventory` and `POST /api/access-grants/:id/revoke` (with its `access.revoke` audit entry). Rust modules follow the TypeScript names: `access_grant_store`, `access_inventory`, `access_grants`.
- **Stayed TypeScript:** storing a credential and completing a setup step. Finishing setup closes the run's open "Verify setup" approvals with an `approval.resolved` workstream event, and workstream rows still update TypeScript's projection. The run snapshot's per-project inventory (`projectAccessInventory`) and the agent's access tools stay too.
- **Shared:** the grant and inventory views were added to `autopilot-contracts`; the "JSON column that may hold JSON text" reader exists once (`db::stored_json`, `db::stored_object`) and `?projectId=` parsing once (`http::query_project_id`).
- **Shared target caveat:** parallel worktrees building into one `CARGO_TARGET_DIR` overwrite each other's `autopilot-contracts` artifact (cargo hashes workspace path crates relative to the workspace root), so a build can link another branch's contracts. Touch the crate and rebuild when imports added on this branch are reported missing.
### 2026-12-02 — The credential broker's Settings routes and the vault reads moved to the Rust server

- **Moved, recorded from TypeScript (`PARITY_RECORD_GROUPS=broker`), then deleted there:** `GET /api/broker/settings`, `POST /api/broker/vault-key`, `POST /api/broker/accounts`, `…/accounts/:id/reconnect`, `revoke`, `billing-evidence`, `GET /api/vault/rotation` and `GET /api/projects/:id/vault`, with `apps/api/src/domain/vault-settings.ts`. `POST /api/broker/mint` stays TypeScript: it spends the vendor's single-use refresh token over the network under a refresh lease.
- **Reverse bridge:** `runtime-control` gains `push-vault`, which names no runtime. The broker's connect, reconnect and revoke send it in their transaction; the hub pushes the vault to every approved connection, and again after each bridge reconnect. `tests/runtime_control.rs` checks a connected worker receives it.
- **Parity:** the server under test gets a fixed `AUTOPILOT_BROKER_SECRET_KEY`, so the broker's public key is recorded. Generated `bracct_` ids are masked.
- **Shared worktree target:** cargo fingerprints compare mtimes, so building several worktrees into one `CARGO_TARGET_DIR` can reuse another worktree's build of a changed crate (touch the changed sources before building), and another worktree's build can replace `target/debug/autopilot-server` while tests run. The server's tests accept `AUTOPILOT_SERVER_BIN`, as the contract tests do, to run a copied build.
- **Verified:** all `autopilot-server` test targets (a changed broker message fails at its three steps); the parity run's only differences are the `memory`/`memory-writes` citation-date ones already on main. Clippy; `autopilot-contracts` lib tests; the API's broker, project vault, harness credentials, stream bridge, worker hub and auth tests (92 pass); contracts stream and fixtures tests; the access, agent and projects contract tests; `tsc` for `apps/api` and `packages/contracts`; `pnpm docs:check`.

### 2026-12-02 — Settings and access moved to the Rust server

- **PR review fixes:** a real Postgres listener disconnect plus a live WebSocket worker reproduced a lost revocation: removal returned 200 but the socket stayed open. The hub now rereads persisted decisions for each notification and reconciles every live worker after reconnect (retrying failed reads). `tests/runtime_control.rs` exercises the same outage. The existing memory parity recordings also expired with the day: citation dates are now checked against `assessedAt` and masked as generated data on both sides of the comparison, retaining the rest of the citation.
- **Moved, recorded from TypeScript, then deleted there:** the runtimes (list, approve, reject, remove, limit), Settings › Access (investigation targets, rules and modes), and the accounts, vault and vault settings reads.
- **Reverse bridge:** a runtime decision has to reach the live worker connection, which the TypeScript worker hub holds. The stream bridge gains a `runtime-control` message (`stream.ts`/`stream.rs`, constant `RUNTIME_CONTROL_ACTIONS` in the contracts fixtures). The Rust routes send it in the decision's transaction, and `stream-bridge.ts` hands it to the hub (approve, reread the limit, or disconnect) instead of to clients.
- **Shared:** runtimes and client devices go through one decision path (`domain/approvals.rs`); `apps/api/src/domain/testing.ts` gains SQL helpers for runtime and device decisions and for investigation rules, targets and modes, which the TypeScript tests of the hub, the vault and the investigation tool use for setup. The harness test setup for Rust unit tests is shared (`plugins::register_builtin_harnesses`), and the harness summary tests moved from TypeScript to `domain/vault.rs`.
- **Contracts:** the investigation target and rule views and their lenient readers were added to the Rust crate.
- **Difference, deliberate:** a computer's `online` in the investigation overview read the hub's sockets in TypeScript; Rust reads `runtimes.status`, which the hub sets on connect and clears on close (and at start). The test data marks runtimes offline because no worker connects there.
- **Main moved underneath:** #797 (project settings as a Planning tab) changed the default layout; main re-recorded `commands` itself (`ec844d80`), which this branch merged.
- **Verified:** `cargo test -p autopilot-server` (a changed runtime, rule or account message each fails at its step), clippy; `pnpm contracts:test`, `pnpm --filter @autopilot/contracts test`; `pnpm --filter @autopilot/api test` 1149 pass, 1 skipped; `pnpm --filter @autopilot/dev-portal test` 34/34; `pnpm docs:check`; `pnpm typecheck`.

### 2026-12-01 — The note lifecycle commands moved to the Rust server

- **Moved, then deleted from TypeScript:** `projectNote.create`, `update`, `shape`, `archive`, `restore` and `transfer`, with `apps/api/src/domain/note-transfer.ts`. Recorded from TypeScript (`PARITY_RECORD_GROUPS=note-commands`), matched by Rust on the first run. Each write announces `{ kind: "notes", projectId }` (both projects for a move, plus `note-captures`) in its transaction; the parity test's stream check sees them, and fails when the capture-tray hint is dropped.
- **Kept in TypeScript:** promotion, refinement and capture, and the notes read model they and the MCP endpoint use.
- **Re-recorded after merging main:** `tools` (`PARITY_RECORD=rust PARITY_RECORD_GROUPS=tools`), because main added the built-in `planning.ask` tool, and `tools` and `commands` again for the tech-debt plugin (#790: four tools, one plugin in the workspace). Each fixture diff was checked to only add those entries. This is the case the "Moving an API route to Rust" pattern's **Watch** line describes.
- **Tests:** TypeScript tests of promotion, refinement and capture set their notes up in SQL (`storeProjectNote` in `apps/api/src/domain/testing.ts`); the tests of the moved lifecycle are covered by the recording instead.
- **Verified:** `cargo test -p autopilot-server`, clippy; `pnpm --filter @autopilot/api test` 1127 pass, 1 skipped; `pnpm --filter @autopilot/dev-portal test` 34/34; `pnpm docs:check`; `pnpm typecheck`.

### 2026-12-01 — Notes reads, client devices and usage moved to the Rust server

- **Moved, then deleted from TypeScript:** `GET /api/projects/:id/notes` and `…/notes/:noteId`, the client device list and its approve/reject/remove decisions with the `device.register` command, and `GET /api/usage`. Each group was recorded from the TypeScript handlers (`PARITY_RECORD=typescript PARITY_RECORD_GROUPS=notes,client-devices,usage`), the Rust server matched every answer, and recording from Rust gave identical files. `PARITY_RECORD_GROUPS` is new: it records only the named groups, since the older groups' TypeScript handlers are gone.
- **Kept in TypeScript:** the notes read model (the MCP endpoint, planning and refinement call it) and the device list (the vault settings read it).
- **Shared:** `domain::projects::exists` replaces four copies of the project lookup in the Rust server; `domain/testing.ts` gains SQL helpers for client devices, used by the vault tests.
- **Behaviour change:** a usage duration derived from a run's timestamps kept whole seconds only in TypeScript (it parsed `String(Date)`); the Rust server keeps the milliseconds. The recorded runs use whole-second timestamps, where both agree.
- **Verified:** `cargo test -p autopilot-server` (the parity test fails when a note's 404 message changes), clippy; `pnpm --filter @autopilot/api test` 1130 pass, 1 skipped; `pnpm --filter @autopilot/dev-portal test` 34/34; `pnpm docs:check`; `pnpm typecheck`.

### 2026-12-01 — Ported routes exist once: the TypeScript copies are deleted, and the parity test holds Rust to recorded answers

- **Why:** every route moved to Rust kept its TypeScript handler as the reference the parity test compared against, so each fix to a ported route had to be made twice.
- **Parity test:** `apps/server/tests/parity.rs` runs each group's requests in order against one side and compares every answer (status and JSON, generated ids and timestamps masked) with `apps/server/tests/fixtures/parity/<group>.json`. The recordings were written from the TypeScript handlers (`PARITY_RECORD=typescript`), the Rust server matched every one, and recording from Rust gave identical files; changing one Rust error message made it fail at that step. Forwarded command types and idempotency replayed across languages are still checked against both sides, because both still answer them.
- **Deleted from `apps/api`:** the routing, tool, MCP settings, memory (all but the agent tool endpoints), settings and references handlers, and the code only they used: most of `domain/routing.ts` (all but `resolvePolicyRoute`), the tool library's write path and views in `domain/tools.ts`, the MCP client lifecycle in `domain/mcp-access.ts`, `domain/references.ts`, and `MemoryService`'s correction, sharing, index and run-context methods. Tests of behaviour that still runs in TypeScript (run routing, tool leases, the MCP protocol, memory recall) now set their rows up in SQL; the tool helpers are in `apps/api/src/domain/testing.ts`.
- **Unchanged:** `POST /api/commands` and `/api/health` stay in TypeScript too (forwarded command types; the server's readiness check). `AUTOPILOT_API=typescript` now lacks the ported routes and is for debugging the TypeScript API only.
- **Verified:** `cargo test -p autopilot-server`, clippy; `pnpm --filter @autopilot/api test` 1133 pass, 1 skipped; `pnpm --filter @autopilot/dev-portal test` 34/34 against the Rust server; `pnpm docs:check`; `pnpm typecheck`.

### 2026-12-01 — Each response says whether Rust or TypeScript answered; the contract tests run the Rust server; the TypeScript copy of the workflow route is gone

- **Why:** with the API image running `autopilot-server` (above), a request that fails on the cluster could come from a broken port or from the TypeScript fallback, and nothing showed which. Before that change, a TypeScript copy of the Rust-only `GET`/`PUT /api/projects/:id/workflow` had been added so the Workflow Canvas would not 404 on the cluster (19794b59). It is no longer needed, and keeping it means two implementations of one route.
- **Changed:** every response carries `x-autopilot-served-by: rust` (a route the server owns) or `typescript` (forwarded, including WebSocket upgrades). The smoke test now requires both servers' `listening` lines, health answered by Rust, and an unported route (`/api/snapshot`) answered by TypeScript. The TypeScript workflow route, its test and its parity section are removed; the Rust route and `tests/project_workflow.rs` stay.
- **Contract tests run the deployed shape:** the developer portal's contract tests (`tools/dev-portal/src/contract`) start `autopilot-server`, with the TypeScript API behind it, instead of the TypeScript API alone, so a Rust-only route is held to `docs/api` like any other. The Docs workflow now installs Rust to build it.
- **Fixed, found by that switch:** a proposal made through MCP `propose_work` could never be applied or dismissed on Postgres ("This task changed after the proposal"). It stored the task's `updated_at` through a JS `Date`, which drops Postgres' microseconds; the WASM PGlite the tests used to run on has a millisecond clock, so it never showed. It now reads the timestamp in SQL, as the other proposals do.
- **Verified:** both images built locally (arm64) and passed the smoke test; server tests and clippy; `pnpm typecheck`; `pnpm docs:check`; `pnpm --filter @autopilot/dev-portal test` 34/34; the API's planning and MCP tests.

### 2026-12-01 — CI timing breakdown and a second round of speed-ups (#366)

- **Measured** (Images workflow, job and step durations from `gh api …/actions/runs/<id>/jobs`):
  - Self-hosted runners (runs 46410406371, 46411121709, 46412475162, 46417641489, 46428798566, 46430516120, 46437647474): wall-clock 9.5–23 min, of which 2–10 min was queueing for a runner. Jobs ran 90–560 s; `worker-windows` (350–560 s), `server-rust` (about 300–385 s) and `worker-rust` (about 260–390 s) were slowest, and the `Swatinem/rust-cache` restore alone took about 200 s in each of those three (slow cache fetch from the home network).
  - Blacksmith 2 vCPU (run 46545576588, the `CI_RUNNER` variable): no queueing; `smoke` 370 s (api image build 244 s, then worker 79 s, one after the other), `api-tests` shards 256 s and 304 s, `worker-rust` 270 s (210 s of it compiling for `cargo test`), `check` 150 s (typecheck 87 s), `worker-windows` 167 s.
- **Changes** (`.github/workflows/images.yml`, `deploy/docker/docker-bake.hcl`):
  - `smoke` builds both images with one `docker buildx bake` (`docker/bake-action`): they build in parallel and the shared `rust-build` stage compiles once, instead of the worker image waiting for the api build.
  - The API suite runs in four shards instead of two.
  - Rust caches are saved by main only (`save-if`); pull requests restore main's and skip the upload.
- **Unchanged on purpose:** every job and step still runs, and `publish` still needs all of them. The commands are the same as `package.json` and the developer docs.
- **Watch:** compare the `smoke` and `api-tests` durations of the first main run after this lands with the numbers above; if shards finish unevenly, raise the count or split by file.

### 2026-11-30 — The API image runs the Rust server on Debian 13; new default tabs reach saved layouts

- **Why:** the Stages tab (#700) merged but never showed on the cluster. Its route exists only in `autopilot-server`, while the API image ran the TypeScript API alone (404), and a saved layout never gained a tab added after it was saved.
- **Image:** one `rust-build` stage builds the worker and `autopilot-server`; the API target runs the server, which starts the TypeScript API from `/app` behind it. The PGlite engine's binaries need glibc 2.38, so both images moved from Debian 12 (bookworm) to 13 (trixie). A cross build installs the target's zlib. The cargo target cache was renamed (`-v2`) and `HOME` moved inside it, because a cached build pointed at a PGlite download outside the cache that was gone.
- **Layouts:** `withNewDefaults` / `with_new_defaults` (contracts, both languages, same tests) add a default slot entry a saved layout lacks after its predecessor, and record what was offered in `offeredDefaults`, so a tab the user removes stays removed. Both `loadWorkspace`s apply it to the stored layout.
- **Verified:** both images built locally (arm64) and passed `deploy/docker/smoke-test.sh`, which now also requires a Rust-only route (stages) to answer 200; the API image also served the Rust and forwarded routes against an external Postgres 17 with `DATABASE_URL`. Contracts (TypeScript and Rust), server tests with parity, the API workspace tests, typecheck, clippy and the docs check pass.
- **Watch:** the first deploy runs the server against the cluster database; `/api/version` shows the commit, and the server logs `[server] database DATABASE_URL` at start.

### 2026-11-25 — The Rust server owns `POST /api/commands`; settings and layout commands moved

- **Why not the MCP endpoint, as planned:** its tools read project, ticket and note views and run planning and commands, none of which are ported, so the bridge alone did not unblock it. Commands are what most writes go through, so the dispatch moved first.
- **Dispatch:** the Rust server reads each command's `type`; the ported ones (`app.settings.update`, `layout.save`, `layout.reset`) run there with their idempotency recorded in the shared `command_log`, and every other request is forwarded byte for byte. `PUT`/`POST /api/settings` moved with `app.settings.update`. Layout changes publish `{ kind: "workspace" }` through the stream bridge. How to move the next command: `docs/server.md`.
- **Behaviour change, both sides:** invalid command input now answers with the first issue's message, as the other routes do.
- **Verified:** the parity test covers every settings field and refusal on all three routes, layout saves and resets from the same stored row on each side, forwarded unknown and unported types, an idempotency key replayed across languages without running again, and the workspace hint on the stream; breaking a message, the hint and the replay each made it fail.

### 2026-11-24 — The Rust server announces its writes to open clients; memory corrections and rebuilds moved

- **Stream bridge:** the Rust server sends `NOTIFY autopilot_stream` inside the transaction of each write that changes what a client shows; the TypeScript API, which still serves `/api/stream`, listens (`apps/api/src/domain/stream-bridge.ts`) and publishes each message on its bus, in delivery order. Chat rows travel as a pointer to their `seq`, hints as they are; the protocol is `stream.ts`/`stream.rs` in the contracts. How it works and how a ported write uses it: `docs/server.md`.
- **Fixed:** `PUT /api/projects/:id/workflow` (Rust only) changed a project without telling open clients; it now publishes `{ kind: "projects" }`.
- **Moved:** memory corrections and index rebuilds. A correction's chat event and planning hint go through the bridge. The parity test compares the corrected memories, the chat events written, and holds `/api/stream` open to see them arrive.
- **Contracts:** the memory content filter (`memory-content.ts`) moved from the API into the contracts, with a Rust port held to it by generated vectors (`fixtures/memory-content.json`, every rule on each side of it). It is a security boundary used by three write paths in two languages, so it exists once and is tested once. The search-vector SQL is a shared constant.
- **Not copied on purpose:** the TypeScript rebuild answer counts pending memories after scheduling the rebuild, so its `pending` depends on a race; the Rust answer reads the state before the rebuild starts.
- **Verified:** server, contracts and worker tests and clippy; the TypeScript API and contracts suites; `pnpm typecheck`. Dropping the projects hint and changing the correction's event payload each made the parity test fail; breaking the AWS-key pattern made the memory-content vectors fail.

### 2026-11-23 — Remote workers follow main by themselves

A fix in the worker (the empty-repository fix, the canvas read-only checkout)
reached no remote Mac until someone pulled and restarted it there, and nothing
showed which build a worker ran. `pnpm dev` in remote-worker mode now fetches
main every 10 minutes and, once the worker is idle, fast-forwards, rebuilds and
restarts it. Workers report `commit` and `updateNote` in their capabilities,
shown in Settings → Computers. Needs one last manual update on each Mac (pull
and restart `pnpm dev`) to get the new supervisor. See `docs/deployment.md`.

### 2026-11-23 — Merging a workstream removes its worktrees

- **Changed:** a merged workstream (provider sync, Merge in the app, or a local fast-forward) now has its checkouts removed like an archived one: the API's `DATA_DIR/worktrees/<id>` and every git runtime's worktree (`workspaces.release`). About 199 GB of worktrees of already-merged pull requests had piled up on the Mac Studio runtime.
- **Changed:** releasing no longer commits uncommitted leftovers onto the branch as `Archived: <title>`. It keeps only the checkout's HEAD commit under `refs/autopilot/released/<id>` (API mirror and worker repository cache), so the worktree can be restored with `git worktree add <path> refs/autopilot/released/<id>`.
- **Added:** the backlog is cleaned up without a manual step. On start, the API removes its checkouts of every merged or archived workstream with no run in flight; a git runtime that connects is sent the 2000 most recently finished (merged or archived) workstreams instead of the 500 most recently archived.
- **Watch after deploy:** the runtime's `worktrees/` directory should shrink once the worker reconnects to the updated API (`worker.log`: "removed the worktrees of N finished workstream(s)").

### 2026-11-22 — The worker keeps a log file

A run on rt_local sent no events for 16 minutes after an API restart while its
lease kept renewing; the worker's output had gone with its terminal, so the
cause could not be found. The worker now appends every log line to
`<AUTOPILOT_WORKER_DATA_DIR>/worker.log` (rotated at 10 MB) and logs each run's
start, messages lost to a disconnect, and every 5 minutes without a harness
event. Look there first when a run looks stuck.

### 2026-11-22 — A push the forge refuses for good no longer repeats on every run

- **Why:** workstream `ws_bafadf79e2` changed `.github/workflows/images.yml`. GitHub refused the push because the OAuth connection had only the `repo` scope, the worker reported it as "needs push rights … its next run there pushes them", and the follow-up run pushed again and failed the same way. The agent, resuming its session, reported the work as committed and the pull request as on its way.
- **Changed:** the worker classifies a refused push (`branch_moved`, `credential`, `workflow_scope`, `rule`, `other`) and reports `pushRefused` in `complete`. A refusal that would repeat is stored on the hold (`workstreams.unpushed_refused`, `refused` on `workstream.unpushed.held`): no run is leased, and the attention offers **Try the push again** (`workstream.unpushed.retry`) and **Discard**. The GitHub OAuth connection now requests `repo workflow`. Every follow-up run starts with how the previous run ended (`apps/api/src/domain/run-brief.ts`), and the pull-request prompt no longer promises a PR. At boot, runs the table records as ended get their missing ending event (`run-reconcile.ts`), so a steering interrupt cut off by a restart no longer leaves a workstream "running".
- **After deploy:** reconnect GitHub in the app so the connection gets the `workflow` scope (an existing token keeps the scopes it was granted), then press **Try the push again** on any workstream that shows "The forge refused the push". `select id, unpushed_refused from workstreams where unpushed_refused is not null;` lists them.

### 2026-11-21 — Moved memory reads, sharing and the settings read to the Rust server

- **Moved:** memory search, a memory's detail, the index state, the candidate inbox, a project's and a workstream's run memory contexts, sharing a memory, and `GET /api/settings` (with the install-wide Jev view). All are held to the TypeScript handlers by `tests/parity.rs`, against fixtures for an indexed, a superseded, an unindexed and a shared memory, versions, candidates and run contexts.
- **Stays in TypeScript, on purpose:** corrections append a chat event and broadcast; corrections and index rebuilds both write the search vector, so `MEMORY_SEARCH_VECTOR_SQL` keeps one writer. The agent tool endpoints authenticate a lease. `PATCH` and the rebuild `POST` reach TypeScript through the server's per-method forwarding.
- **Parity detail:** `ts_rank_cd` returns float4. Node parses Postgres' shortest text form (`0.1`), while sqlx would widen the binary value (`0.10000000149…`), so the server reads the rank as text before scoring.
- **Behaviour change, both sides:** invalid memory query or share input now answers with the first issue's message instead of zod's issue list as JSON, as the MCP routes did in #458.
- **Verified:** the parity test, with changing the score weight and dropping the Jev view each making it fail; server tests and clippy; the API suite (869); `pnpm typecheck`.

### 2026-11-21 — The API image was missing the canvas plugin's dependencies

- **Why:** "Map the current app" answered "Not Found" on the cluster. The API log showed `[plugin autopilot.canvas] routes not served: Cannot find package 'zod'`: the Dockerfile's `deps` stage listed each plugin's `package.json` by hand and `plugins/canvas` had never been added.
- **Changed:** a `manifests` stage gathers every `packages/*/package.json` and `plugins/*/package.json` before `pnpm install`, and the smoke test fails when the API logs that a built-in plugin's routes are not served or it failed to start.


### 2026-11-20 — Moved the tool library and MCP settings routes to the Rust server

- **Moved:** the 8 `/api/tools*` routes and 8 MCP settings routes (`GET /api/mcp`, clients, grants, the call log) to `apps/server`, held to the TypeScript handlers by `tests/parity.rs`, now one boot for every group. `POST /api/mcp` stays in TypeScript.
- **Plugin state for the server:** whether a tool is `executable` depends on the tools the plugins in effect register, which only the TypeScript plugin runtime knows. It now records them in a new `plugin_runtime` table after every reload, and the server reads that record. The parity test asserts that the GitHub plugin's tool reads as executable, so both sides agreeing on `false` cannot hide a broken record.
- **Contracts:** `CORE_TOOL_HANDLERS`, `TOOL_ENV_SECRET_NAMES` and `TOOL_INTEGRATION_SECRET_FIELDS` moved from `apps/api/src/domain/tools.ts` into the contracts (TypeScript, Rust and `constants.json`), so the two servers read one list.
- **Behaviour change, both sides:** invalid input to `POST /api/mcp/clients` and `PUT /api/mcp/clients/:id/grants/:projectId` now answers with the first issue's message, like every other route. It used to be zod's whole issue list as a JSON string.
- **Verified:** the parity test, with one changed message per group to see it fail; server, contracts and worker tests and clippy; the API (850) and contracts (165) suites; and `pnpm typecheck`. `export-to-postgres.test.ts` seeds the new table, since it requires a row in every table.

### 2026-11-19 — Started porting the API to Rust (`apps/server`)

- **Added:** `apps/server`, the `autopilot-server` binary (axum and sqlx). It owns the port and the database, starts the TypeScript API as a child on a loopback port against the same database, and forwards every route it has not ported. HTTP, server-sent events, git transfers and the worker's WebSocket all stream through. Ported so far: health, auth session/login/logout, the eleven `/api/routing/*` routes, and the built-in harness registry. `pnpm dev` runs it (`AUTOPILOT_API=typescript` for the old path), and a `server-rust` CI job runs its tests and clippy. How it works and how to move a route: `docs/server.md`.
- **Database:** embedded PGlite is now the native `pglite-rs` engine in multi-process mode, in `DATA_DIR/pgdata-native`. It is PostgreSQL 17; the WebAssembly PGlite wrote PostgreSQL 18 files to `pgdata`, which 17 cannot open. The first start over such an install runs `maintenance.ts` and then `export-to-postgres.ts` into the new database (counts and fingerprints checked), and never writes `pgdata`. `DATABASE_URL` installs (the cluster) are unaffected.
- **Parity:** a ported route keeps its TypeScript handler as the reference. `apps/server/tests/parity.rs` sends each request to both and fails on any difference in status or JSON; a one-character message change was used to check it catches one.
- **Also:** the TypeScript API stops itself when its supervising server is gone (`AUTOPILOT_SUPERVISOR_PID`), and the server stops a postmaster a killed predecessor left running. Parsing a plugin's `definition.json` moved into `autopilot-contracts` (`plugin_harness_definitions`) for the worker and the server, and `scripts/worker.mjs` became `scripts/rust-binaries.mjs`, which builds both binaries.
- **Verified:** `pnpm dev` with the worker registering through the server, the native app attached to it (captured), a `kill -9` of the server (the child stops, and the next start stops the orphaned postmaster and reopens the data), and the WASM-to-native copy on a real install.
- **Fixed while merging main:** `pglite-rs` unpacks PostgreSQL into the temp directory once and trusts its `.extracted` mark. A day later macOS's temp cleaner had removed all but 6 of its 682 files and left the mark, so initdb failed on a missing `postgres.bki`. `src/pglite_runtime.rs` now removes a marked runtime that lacks its core files before the engine starts, and the crate unpacks it again. To support that, the server is now a library plus a thin binary, so the parity test uses the same repair.
- **Not changed:** the Docker image still runs the TypeScript API directly. Switching it is a separate change, because the cluster autodeploys from it.
### 2026-11-19 — Image builds on the home runner use a cache registry beside it

- **Why:** with `CI_RUNNER` pointed at the home runners, the smoke job's worker build took 44 minutes. The compile was 1m 19s; the rest was fetching cached layers from GitHub's cache at about 0.3 MB/s (a 507 MB layer took 27 minutes), although the machine's own link measured 10 MB/s.
- **Changed:** the Images workflow reads the repository variable `BUILD_CACHE_REGISTRY` (`host:port`, plain HTTP). Set, the layer cache is read from and written to that registry; unset, it is GitHub's cache as before. The home runner stack runs a `registry:2` service bound to the Docker bridge only (`172.17.0.1:5000`).
- **Switching runners:** set the variable together with `CI_RUNNER` when moving to the home runners and delete it when moving back; a runner that cannot reach the registry only loses the cache, the build still runs.
- **Upkeep:** each publish replaces the cache under the same name, so old layers pile up in the registry's volume until its garbage collection runs.

### 2026-11-19 — Window capture reads the app's own frame; re-verify on any GPUI upgrade

- **Why:** agents run on Macs whose session is locked and whose display is asleep. There the window server's image of a window (`CGWindowListCreateImage`, `screencapture`) is fully transparent, so every screenshot was blank.
- **Changed:** `autopilot_ui::harness::capture` is now the only capture path. It copies the frame GPUI rendered out of the window's Metal layer, waits for two identical frames, draws web previews in from WebKit's own snapshot, and refuses a blank result. The window-server path is gone.
- **Depends on GPUI 0.2.2 internals** (`apps/native/ui/src/harness/layer.rs`): the content view's layer is the `CAMetalLayer` GPUI renders into; sending the view `displayLayer:` runs GPUI's frame callback synchronously (`src/platform/mac/window.rs`, `display_layer`), which is what draws a frame while the display link is stopped; the renderer takes `nextDrawable` from that layer, which a subclass set on the one layer records. None of this is public API.
- **Platform side:** the worker refuses a blank image on `autopilot image add` and on a playbook capture (`autopilot_platform::screenshot`, shared with the native capture). An engineering run can record playbook entries (`autopilot playbook set`, tool `playbook.record`; the tool catalog seed went to version 6, which adds the grant for the engineering role on the next boot). To see what agents recorded: `select id, configuration->'playbook'->'recorded' from projects where configuration->'playbook' ? 'recorded';`.
- **On any GPUI upgrade:** run `cargo run -p autopilot-ui --example web_preview -- --capture /tmp/a.png --capture-hidden` and the same for `autopilot-chat --example transcript`; both must print `captured` with a non-blank measurement, then repeat on a locked Mac (over SSH is enough). Newer GPUI (Zed `main`, not yet in a crates.io release after 0.2.2) has `Window::render_to_image`, which renders the scene to an offscreen texture; when the pinned version has it, replace `harness/layer.rs` with it and delete the layer subclass.

### 2026-11-19 — A failed push no longer loses work or blames the harness sign-in

- **Why:** on a `forge` workstream a run's push failed with an expired GitHub token. The run was reported as `credential rejected: claude refused CLAUDE_CODE_OAUTH_TOKEN`, the next run reset the branch to the base and dropped the commit, and the follow-up was leased to another computer that could not see it.
- **Changed:** only the harness CLI's own exit can be read as a rejected harness credential, and the message keeps what the harness said. The worker renews the forge credential from the control plane (`POST /api/agent/tools/forge-access`) before a forge command when the one it holds is older than 30 seconds, and once more when the forge refuses it. Commits that did not reach the remote stay on the branch in the worker's checkout and are pushed by the next run; ones that no longer fit are kept under `refs/autopilot/unpushed/`. The workstream is pinned to the runtime that holds them (`workstreams.unpushed_runtime_id`, `unpushed_sha`) until it pushes or the user discards them.
- **Watch after deploy:** `credential rejected:` lines in the worker log should now end with what the harness said. A workstream stuck on "Waiting for <computer>" is waiting for a computer that holds unpushed commits; `select id, unpushed_runtime_id, unpushed_sha from workstreams where unpushed_runtime_id is not null;` lists them.
- **By hand, if a pin must go without the app:** send the `workstream.unpushed.discard` command for that workstream. Backup refs on a worker are listed with `git for-each-ref refs/autopilot/unpushed` in `<worker data dir>/repos/<repoId>.git`.

### 2026-11-18 — Ported the worker to Rust; removed the TypeScript worker

- **Replaced:** `workers/runtime-agent` (TypeScript) with `apps/worker`, the `autopilot-worker` binary. It covers the same ground: the protocol, the runtime identity, the vault, detection, usage, model catalogs, the git transport, the lease runner, the scripted adapter, the installers, OpenShell, and the `autopilot` tool command, which is now the binary itself instead of a generated Node script. `pnpm dev`, `pnpm native` (via `scripts/worker.mjs`), the worker image and CI all build and run it.
- **Compatibility:** a runtime key the TypeScript worker stored (`v1:` + PKCS#8 in the same keychain item or file) still opens, so an approved runtime stays approved.
- **Plugins:** each harness's worker half is a Rust crate under `apps/worker/plugins`. Each harness definition moved to `plugins/harness-*/definition.json`, so the server half and the worker read one source. The built-in harness manifests dropped their `worker` entry. JavaScript worker plugins (worker plugin API v1, `plugins.update`) are no longer loaded; the control plane still packages them until the API port decides their future.
- **Consolidated:** the OS secret store and the machine id moved from `apps/native/shared` into `crates/platform`, which both clients now use. `git-access.ts` and `Date#toISOString` were ported to `crates/contracts`.
- **Verified:** scripted runs end to end over the shared and git transports, a live Claude Code run, and `deploy/docker/smoke-test.sh` on locally built images.
- **Merged main (#360–#387) into the port:** main's TypeScript worker changes were ported rather than kept: forge workspaces (`LeaseGit` forge/mirror, forge fetch/push with `--force-with-lease`, diff stat, changed paths, `mergesCleanly`, `cancel.keepWork`), encrypted workspaces at rest (`apps/worker/src/workspace_vault.rs`; the passphrase matches the TypeScript derivation, so existing volumes unlock), the shared tool-call pairing (`apps/worker/kit/src/tool_calls.rs`) with every harness's stream tests, the toolchain PATH and home, Codex writable roots and `localImage` input, the tool command's post timeout, and Claude's versioned model labels.
- **Merged main again (#384–#391, voice):** ported account usage read with each account's own credential (`credentials.usage`, `broker.token`; `apps/worker/src/profile_usage.rs`, `credential_usage` on Claude, Codex and DSH, Claude's rate-limit header probe), `workspace.exec` playbook commands, git fetch progress and one fetch per repository cache at a time, Claude's fresh start when its session lives on another computer, and the `voiceChat` capability. `command-line.ts` and `repositoryNameFromRemote` were ported to `crates/contracts`.
- **Watch:** a harness CLI's stream format changes now mean a Rust change in its crate. The Codex app-server test needs `node` (it drives `tests/fake-codex-app-server.mjs`).

### 2026-11-17 — Forge workspaces: the control plane stops handling repository contents

- **Why:** the API container on the Pi (512 MB) kept being OOM-killed (exit 137). For a worker with its own checkout it still cloned the repository, checked out a working copy at every lease, packed over `/api/git`, merged, diffed and pushed.
- **Changed:** a workstream now has a mode, fixed by the first runtime that claims it. `forge` (a git runtime advertising `forgeWorkspace`, a repository on a registered forge with a credential): the worker fetches from and pushes to the forge, and the API keeps only the branch name and `workstreams.head_sha`. `mirror` (everything else): the previous model. Starting a ticket and adding a forge repository no longer clone anything; the mirror is prepared when a `mirror` claim first needs it.
- **Bounded:** mirrors get `pack.threads=1`, `pack.windowMemory=64m`, `pack.deltaCacheSize=32m`, `core.packedGitLimit=128m`, `core.packedGitWindowSize=16m`, `core.deltaBaseCacheLimit=32m` (applied the next time a mirror is opened through `ensureMirror`/`setRemote`), and a run's diffstat no longer builds the patch.
- **Left on disk, on purpose:** existing mirrors (`DATA_DIR/repos/<repoId>.git`, and any `*.partial-*` an interrupted clone left) and checkouts (`DATA_DIR/worktrees/<workstreamId>`) are not deleted or migrated. Workstreams started before this stay `mirror` and still need their mirror.
- **Removing them by hand** (the operator decides; nothing does this automatically). A mirror is safe to remove once no unarchived workstream of that repository is `mirror`:
  1. List what still needs a mirror: `select r.id, r.name, count(*) from workstreams w join repos r on r.id = w.repo_id where not w.archived and coalesce(w.workspace_mode, case when w.repo_ready then 'mirror' end) = 'mirror' group by 1, 2;`
  2. Check those branches are on the forge or no longer wanted; a `mirror` branch that was never pushed exists only in that mirror.
  3. Stop the API (or make sure no run is active), then remove `DATA_DIR/repos/<repoId>.git` and the matching `DATA_DIR/worktrees/<workstreamId>` directories. On the Pi: `docker run --rm -v autopilot_autopilot_data:/data alpine rm -rf /data/repos/<repoId>.git`.
  4. Nothing else needs changing: `repos.mirror_path` may point at a missing directory, and a later `mirror` claim clones it again.
- **Watch after deploy:** `/data/repos` should gain nothing for forge repositories, and `why-api-restarts.py` should show no new kill. Branches now appear on the forge before a pull request exists.

### 2026-11-17 — Git workers fetch from the forge; archiving removes checkouts

- **Changed:** a `git` transport lease now names the repository's forge (`lease.git.forge`), with the forge's git credential sealed to the runtime's X25519 key. The worker fetches the base branch from the forge and only the workstream's own commits from the API. If the forge can't be reached, it falls back to the API's mirror and logs why.
- **Added:** archiving a workstream removes the API's checkout (`DATA_DIR/worktrees/<id>`, with leftovers committed to the branch first) and sends git runtimes `workspaces.release`, which removes their worktree. Runtimes that were offline get the 500 most recently archived workstreams on reconnect. This replaces "nothing prunes worker clones" from 2026-11-12; the per-repository bare repositories are deliberately left alone (refs and objects); pruning them is parked.
- **Consolidated:** the three `GIT_CONFIG_*` builders (GitHub plugin, `git-http.ts`, worker) now use `gitConfigEnv` in `packages/contracts/src/git-access.ts`.

### 2026-11-16 — Removed the Electron and Tauri shells; added the Rust contracts crate

- **Removed:** `apps/desktop` (Electron) and `apps/tauri`, with their scripts (`app:*`, `tauri:*`, `scripts/bundle-app.mjs`), the CI step, the Dockerfile copy, the ignore entries and their lockfile entries (548 lines). The bug-report `shell` enum still accepts `tauri`/`electron`, so reports already stored keep validating.
- **Restructured:** a root Cargo workspace (`Cargo.toml`, `Cargo.lock`, `target/`) holds `crates/contracts`, its derive crate and the native crates. `pnpm native:*` and `scripts/native.mjs` build from the root.
- **Added:** `crates/contracts`, the Rust port of `packages/contracts`. It is kept identical by generated fixtures (`pnpm --filter @autopilot/contracts fixtures`) and a `contracts-rust` CI job. Native `shared` now uses it for runtime identity, harness credentials, the machine id, change-request readiness, the harness policy and model normalisation.
- **Merged main's plugin foundation (#297):** harnesses and trackers became plugins, so the Rust `harnesses` module is now a runtime registry (`set_harness_definitions`), tracker providers are validated strings, and `workspace.rs` ports the plugin manifests and layout. The schema runtime gained `z.looseObject` and keyed `z.record`; the nine new native plugin crates joined the root workspace. Conformance grew to 211 schemas and 6,627 cases.
- **Merged main again (#299–#316):** ported the account state (`isConfiguredAccount`), per-computer agent limits (`agentsPerComputer`), pending-message and design-reply attachments, the stricter intent resolution, and removed `harness_instances`. Native's credential module keeps main's app helpers (`agent_limit_choices`, `pasted_secret`). Fixed main's `chat` example, which no longer compiled after `PendingMessage` gained attachments.
- **Watch:** every contract change regenerates the fixtures and ports the change to Rust in the same commit; a stale fixture fails the TypeScript tests.

### 2026-11-15 — Made the image workflow faster and cheaper

- **Measured** (runs 43750964505, 43751260828, 43754249792):
  - `check` took 12–19 min, almost all of it `pnpm test`, and the API suite alone took 1,057 s of that (contracts 6 s, worker 24 s, desktop 1 s).
  - `smoke` took about 3 min.
  - `publish (worker)` took about 6.5 min, against about 1.7 min for api: the harness-CLI install layer sat after the app copy and was rebuilt under QEMU on every commit.
  - A main run queued for 23 min behind the previous main run's tests.
- **Cause of the slow API suite:** every `openMemoryDb()`, about 165 calls, booted a fresh PGlite and ran the whole schema and every migration. That's about 1.3 s locally and several seconds on CI.
- **Changes:**
  - `openMemoryDb` migrates once per test process and restores a data-dir snapshot for each database (about 130 ms). It also closes databases a test leaves open, because a restored PGlite otherwise keeps the process alive. Locally the API suite went from 129 s to 59 s, with all 672 tests passing.
  - The API suite runs as two CI shards (`TEST_SHARD`, Node's `--test-shard`) beside a `check` job for the typecheck and the small suites.
  - The Dockerfile installs the OS packages and harness CLIs in stages that don't depend on the source; the CLIs are refreshed daily through `HARNESS_CLI_REFRESH`.
  - `.dockerignore` excludes `apps/native`.
  - Main runs no longer queue behind each other; only publishing is serialised.
  - PRs that touch only `apps/native`, `docs` or Markdown skip the workflow.
- **Watch:** if a test needs a non-default database, it should boot its own PGlite rather than change the shared snapshot.

### 2026-11-15 — Moved the control plane to the Pi cluster; Macs became workers

- **What:** the API now runs as Portainer stack `autopilot` (id 21) on `swarm-manager-01`, the SSD-backed node labelled `autopilot=true`. It uses database `autopilot` on the shared Postgres and is reached at `http://192.168.2.188:3011` (LAN only for now). Port 3001 was already taken by `thuisbar-dashboard`. The Pi worker is scaled to 0 (`AUTOPILOT_WORKER_REPLICAS=0`). The MacBook (`rt_local`) and the Mac Studio (`rt_mac_studio`) take leases over git.
- **How:** `db:export-to-postgres` copied 157,947 rows across 67 tables, with counts and fingerprints matching, plus a 967 MB file tarball. The local `pgdata` is kept as `.data/pgdata.pre-cluster`. The stack's secrets live in `/root/autopilot/autopilot.env` on the manager (mode 600) and in the Portainer stack env.
- **Snags:**
  - The data volume was created and filled before the stack existed, so `/data` belonged to root and the API failed with `EACCES mkdir /data/git-hooks`. The docs' load command now also chowns `/data`.
  - Portainer's first create failed with "network shared … could not be found". The second attempt worked.
  - The manager has no `sftp-server`, so the tarball was streamed with `ssh cat`.
- **Open:**
  - The API has no `GITHUB_TOKEN`, so change-request sync and pushes fail.
  - 29 repos had no mirror on the Mac; the API will create them from their remotes on first use, which also needs that token.
  - 10 worktrees with uncommitted changes stayed on the MacBook in `.data/worktrees`.

### 2026-11-15 — Image builds had been failing on `main` since 2026-11-13

- **Symptom:** every `Images` run on `main` after `feea7ae` failed, so nothing was published to Artifact Registry and the cluster could only run the 2026-11-12 images.
- **Cause:** three worker tests went stale when completions started carrying a `usage` report. One of them caught a real bug: `reportedUsageFromEvent` added only the first cache count it found, so Claude's cache-read tokens were left out of the input total. The Docker smoke test stopped at `queued`, because new runtime keys need approval (#261) and the smoke worker was never approved.
- **Fix:** both cache counts are now added. The chat-runner tests check `usage` separately from the exact comparison. `deploy/docker/smoke-test.sh` approves `rt_smoke` through `POST /api/runtimes/:id/approve`.

### 2026-11-15 — `pnpm native` gave up while the database was still opening

- **Symptom:** `[api] starting: open database`, then `[dev] the API did not become healthy in time`. The API process was in disk wait at low CPU.
- **Cause:** after the 2026-11-14 freeze, `pgdata` held about 320 MB of WAL, and the pull had brought in new migrations. Opening took longer than the 45 s `scripts/dev.mjs` waits. Each attempt was killed before it finished, so the next one started over.
- **Fix:** opened the database once without a time limit (a small `openDb()` script with `AUTOPILOT_DB_LOG=1`). It finished, and later opens took about 12 s.

### 2026-11-14 — An agent committed a package cache; the API stopped answering

- **Symptom:** the native app kept showing "reconnecting" and `/api/health` timed out, while the API process sat at 40–60% CPU. A CPU profile (enable the inspector with `kill -USR1 <api pid>`, then `Profiler.start` over `ws://127.0.0.1:9229`) showed the time in PGlite decoding rows and in `refreshWorkstream` → `project()`.
- **Cause:** workstream `ws_5e1e657a31` (#263, `dsh / deepseek-flash`) pointed Cargo's cache and a Postgres data directory inside its worktree (`.cargo/registry`, `apps/.cargo/registry`, `.data-screens/pgdata`). The platform commit (`git add -A`) committed all of it: 45,147 files, +11M lines. The worker then emitted one `file.changed` event per file, about 27k. Each event re-projects the workstream's full event log, so the cost grew quadratically.
- **Repair:** rewrote the two local, unpushed agent commits with `git filter-branch --index-filter 'git rm -r --cached --ignore-unmatch -q .cargo apps/.cargo .data-screens'` in the workstream's worktree. The branch went from 45,147 files to 53. The pre-rewrite head is kept as `backup/gh-263-before-cleanup` in the mirror `.data/repos/repo_4f2bc87220.git`. The 27k `file.changed` events stay in the log, so that workstream's file and line counts stay inflated.
- **Prevention:** `stageWorktree` now leaves package caches (`.cargo/registry`, `.cargo/git`, `node_modules`, `.pnpm-store`, `.npm/_cacache`) out of the stage at any depth. `commitWorktreeChanges` refuses a non-merge commit of more than 1,000 files (`AUTOPILOT_MAX_COMMIT_FILES`), naming the largest directories. `.gitignore` covers `.cargo/` and `.data-*/`.

### 2026-11-12 — Runtimes on another machine take work over git

- Removed the "workers must share the control plane's disk" limitation. A runtime that cannot read `DATA_DIR/install-id` now takes leases in `git` mode: it clones from `/api/git/<repoId>.git` (served by `git http-backend`, authorised by a lease token) and pushes to `refs/autopilot/runs/<runId>`; the API fast-forwards the branch on `complete`. Modes and the security model are in `docs/deployment.md`.
- Operational notes:
  - The API needs git's `http-backend` (`git --exec-path`/git-http-backend). Without it the API logs a warning and remote runtimes get no leases, as before.
  - A Mac worker keeps clones under `~/.autopilot/runtimes/<id>` (or `AUTOPILOT_WORKER_DATA_DIR`). Nothing prunes them yet; delete the directory to reclaim space (the next lease re-clones).
  - Left-over `refs/autopilot/runs/*` in a mirror (a run that stalled mid-push) are harmless (nothing reads them; a re-grant of the same run deletes its ref first). Remove them with `git update-ref -d` if they pile up.
  - Runtimes that never upgraded still connect and get no leases; the API logs `does not support the git workspace transport`.

### 2026-11-11 — Recovered a PGlite database that aborted at boot

- **Symptom:** the API died at `starting: open database` with `RuntimeError: Aborted()`. Running with PGlite `debug: 1` showed the real cause: `PANIC: could not locate a valid checkpoint record`. `pg_control` pointed at a WAL record that had been overwritten, most likely after an unclean kill.
- **Fix:**
  1. Backed up `.data/pgdata`, then ran `pg_resetwal -f -D .data/pgdata` using Homebrew `postgresql@18`. It must match the major version in `PG_VERSION`. Delete a stale `postmaster.pid` first.
  2. Removed duplicate primary keys that the lost WAL left visible (1 `workstreams` row, 5 `attention_items` rows), keeping the row with the newest `xmin`. Find duplicates with index scans disabled.
  3. Cleared `pgdata/postgresql.conf`. A previous `AUTOPILOT_DB_RECOVERY=1` run had saved `zero_damaged_pages` and related settings there permanently.
  4. Ran `pnpm --filter @autopilot/api db:maintenance` (reindex, vacuum, checkpoint).
- **Bug fixed along the way:** `db:maintenance` was opening `apps/api/.data` (relative to the cwd) instead of `<repo>/.data`. It reported success while the real database was never touched. It now passes the resolved `DATA_DIR` to `openDb()`.
- **Data loss:** events after about 10:35 UTC were lost with the WAL.

### 2026-11-11 — Container images, Swarm stack and authentication for a cluster install

- Added `deploy/docker/Dockerfile` (targets `api` and `worker`, linux/arm64) and `deploy/portainer/autopilot-stack.yml` + `autopilot.env.example` to run the control plane and one worker on the home Swarm. Steps are in `docs/deployment.md`.
- The stack uses the shared Postgres (`DATABASE_URL`) rather than PGlite: the PGlite data-dir lock is pid-based and every container is pid 1.
- The API refuses a non-loopback bind without `AUTOPILOT_API_TOKEN`, and runtimes enroll with `AUTOPILOT_WORKER_TOKEN`. Runtimes that cannot read the API's `DATA_DIR/install-id` get no leases.
- The harness CLIs in the worker image float on `latest` unless pinned with build args; rebuild the worker image to pick up harness releases.

### 2026-11-11 — Added the native GPUI workspace

- Added the `apps/native` Cargo workspace (GPUI engineering view). Pinned `gpui = "=0.2.2"` from crates.io with the `runtime_shaders` feature, so builds do not need Xcode's separately downloaded Metal toolchain. The macOS helper crates (`objc 0.2`, `core-graphics 0.24`, `image 0.25`, `raw-window-handle 0.6`) match what gpui already links.

### 2026-11-11 — Embedded database aborted again after an in-app update

- **Symptom:** after **Update & restart**, the API logged `stopped unexpectedly (signal SIGKILL)`, then `starting: open database` twice, `could not create file "base/5/…": File exists`, `EADDRINUSE`, and finally `RuntimeError: Aborted()`. Rebooting the machine cleared it.
- **Cause:** the dev supervisor crash-restarted the API it had just stopped on purpose, so two APIs opened one data directory. The old API was always SIGKILLed, because an open `/api/stream` kept `app.close()` from resolving. The data-dir lock let both new processes in. Fixed in PR #144.

### 2026-11-11 — Migrated every chat into the `events` store (S1)

- **What changes at first boot:** `migrateChatStore` copies `planning_events` into `events` in one transaction (verified by count) and renames it to `planning_events_legacy`, then backfills `chat_surface/chat_id/turn_id` on every workstream row in 5000-row ranges. A `schema_markers` row stops the backfill from running again.
- **Measured on a copy of the live install** (81,109 events, 2,280 planning events, 174 workstreams): planning move 36 ms, backfill 1.2 s, so the first boot's database step went from about 1.0 s to 2.3 s. Later boots spend about 2 ms on it. Workstream projections, snapshot and PM transcript were identical before and after (only `updatedAt` differs). A SIGKILL mid-backfill (34,960 of 81,109 done) resumed on the next boot with the same result. The size of `pgdata` did not change.
- **Before upgrading:** stop the app with SIGTERM, then copy `.data/pgdata` (for example `cp -Rp .data/pgdata .data/pgdata.pre-chat-store`). To migrate without starting the app, run `pnpm --filter @autopilot/api db:maintenance`; it runs the migration and then reindexes and vacuums.
- **Verify:** the API logs `[db] chat store: moved N planning event(s)` and `backfilled N workstream event(s)` once. Then `select chat_surface, count(*) from events group by 1` has no `null` row where `workstream_id` is set, and the number of `planning`/`breakout` rows equals `select count(*) from planning_events_legacy`.
- **Roll back:** stop the app and restore the `pgdata` copy. Events written after the upgrade are lost. An older build would recreate an empty `planning_events`; the next upgrade moves any rows written there.
- **Follow-up:** drop `planning_events_legacy` in a later release, once one release has run on the store.

### 2026-11-11 — Worker protocol v2 (C4, C5)

- **What changed:** the control plane speaks worker protocol v2 and still accepts v1. Leases always carry both `chat` (v2) and `purpose` (v1). Workers advertise `capabilities.protocol` in `hello`; the API answers `protocol` in `hello.ok`, and a worker sends v2 messages only to an API that said so. Upgrading the API and the workers in either order is safe.
- **Behaviour change for v1 workers:** a stale planning or design write now gets `stale lease epoch for run <id>` (it was `Stale planning lease` / `Stale design lease`), so an old worker abandons a fenced-out PM or design run instead of finishing it. A stale workstream heartbeat now gets the same error instead of being ignored.
- **Verified:** an isolated stack (`PORT=3093 DATA_DIR=.data-c45`) ran a scripted workstream to `ready_to_merge`, a PM turn, a breakout turn and a design brief with a stub `claude` binary, first with the new worker and then with the worker from `00f6333` (v1) against the new API.
- **Which runtimes are still on v1:** the API logs `runtime <id> speaks worker protocol v1` when one connects. `select id, capabilities->>'protocol' from runtimes` shows the last reported version (null means v1).
- **When v1 can be removed:** one release after every enrolled runtime, including remote Swarm workers, reports protocol 2. Then remove `purpose` from leases, the `planning.*`/`design.*` branches in `readLeaseMessage`, `artifact` on design completes, and the v1 paths in `chatForLease`/`leaseMessageHeader`. C8 is the latest point.

### 2026-11-11 — Moved PM, breakout and design turns into `chat_turns` (C6) and added the chat engine (C7)

- **What changes at first boot:** `migrateChatTurns` (after the chat store migration) copies `planning_turns` and `design_executions` into `chat_turns` in id-ordered upsert batches of 1000, checks that every row arrived with the same status, drops the `planning_actions.turn_id` foreign key and each table's one-active index, and renames the tables `planning_turns_legacy` and `design_executions_legacy`. A `chat_turns.moved` marker records the row counts. Workstream runs stay in `runs`; the `chat_turns_all` view reads both. A `chat_requests` table stores `chat.send` request keys.
- **Measured on a copy of the live install** (40 planning turns, 41 design stages, 174 workstreams, 196 runs; S1 was already applied): the move took 27 ms (planning) and 76 ms (design), so the boot's data-migration step went from about 3 ms to about 107 ms on the first boot and back to about 3 ms after. Time to `listening` was 6.9–8.0 s on the base build and 7.1–9.0 s on this one; nearly all of it is the "start services" step, which this change does not touch. `/api/snapshot`, the PM conversation, the six design reviews, the review list and their `/api/chat` views were identical before and after, except the order of workstreams with equal sort keys, which also differs between two boots of the base build. Row fingerprints of the legacy tables and `chat_turns` matched.
- **Interrupted migration:** with `AUTOPILOT_DB_MIGRATION_BATCH=10`, a SIGKILL after 30 of 40 planning turns were copied left both legacy tables in place. The next boot finished the move with the same row fingerprints and the same endpoint output as an uninterrupted boot.
- **Before upgrading:** stop the app with SIGTERM, then copy `.data/pgdata`. `pnpm --filter @autopilot/api db:maintenance` runs the migration without starting the app.
- **Verify:** the API logs `[db] chat turns: moved N planning_turns row(s)` and `moved N design_executions row(s)` once. Then `select surface, count(*) from chat_turns group by 1` matches `select count(*) from planning_turns_legacy` (planning plus breakout) and `select count(*) from design_executions_legacy` (design).
- **Roll back:** stop the app and restore the `pgdata` copy; turns written after the upgrade are lost. Without a copy, an older build still starts: it recreates empty `planning_turns` and `design_executions` (old turns are then missing from its views), and the next upgrade merges whatever it wrote back into `chat_turns`, failing any newer active turn for the same chat. Checked on the copy: the previous build booted on the migrated database, and this build then merged and dropped the empty tables it had recreated.
- **Behaviour changes:** dispatch is round-robin across workstream, PM and design turns (the old dispatcher always offered PM and design first, so a busy PM queue could hold back engineering runs). `app.update` now also waits for queued or running design stages, as the version endpoint's busy count already did. A design stage can be stopped (`chat.stop`); it ends `cancelled` and the review is not blocked.
- **Verified end to end** on an isolated API (`PORT=3196`, a scratch `DATA_DIR`) with a stub `claude` on `PATH`: a workstream follow-up, a PM turn, a breakout turn and a design reply all completed through `chat.send` (each retried with the same key, which returned the first result), and `chat.stop` cancelled a queued PM turn. The same run passed with the worker from `00f6333` (protocol v1), and the legacy routes still drove a workstream to `ready_to_merge`, a PM turn, a breakout turn and a design brief.
- **Follow-up:** drop `planning_turns_legacy`, `design_executions_legacy` and `planning_events_legacy` one release after this one.

### 2026-11-12 — Added `db:export-to-postgres` to move a Mac install to the cluster

- **What it is:** `pnpm --filter @autopilot/api db:export-to-postgres --to <url> [--dry-run]` copies the PGlite install into Postgres in one transaction (boot schema on the target, refuse a non-empty target, copy in foreign-key order, verify counts and fingerprints, rewrite data-dir paths to `--target-data-dir`, continue sequences) and writes a tarball of `attachments/`, `repos/` and `seed/`. Steps are in `docs/deployment.md`, "Move an existing install to the cluster".
- **Rehearsed on a copy of the live install** (87,306 rows in 37 tables, 83,389 events; 3 `_legacy` tables skipped): snapshot 3–4 s, copy plus verification 31 s on a cold Postgres 16 container (16.5 s on a second run), tarball 592 MB in 42 s (2.7 GB of mirrors, 43 MB attachments), peak RSS 0.9 GB. Rewritten: `repos.mirror_path` 31, `repos.remote_url` 1, `runs.worktree_path` 196, `worktrees.path` 197, `run.leased` worktree 197. Flagged, not rewritten: `repos.source_path` 29, `harness_profiles.source_path` 5, `workstreams.external_path` 59. A new event after the export got `seq` = source max + 1.
- **Parity:** an API on the PGlite copy and an API on the exported Postgres (with the tarball unpacked as its `DATA_DIR`) returned the same `/api/snapshot`, projects, settings, runtimes, harnesses, note captures, four workstream details and chat transcripts, the PM conversation and chat, three design reviews and chats, three tickets, three attachments (byte-identical) and two run diffs (read from the unpacked mirrors), ignoring `updatedAt` and the order of equal-key lists. The one difference was a repository `remote_url` that the Conductor sync at boot rewrote on the PGlite side: it picks a project's repo with `order by created_at limit 1`, and that project's three repos share a timestamp, so each database picks a different one. That is an existing bug in `syncConductorWorkspaces`, not the export.
- **Also checked:** the export refuses while an API holds the data-dir lock and refuses a non-empty target; `--force-empty-target` replaced a populated target; an interrupted export (test hook) left the target empty.

## Recurring Patterns

### Moving a legacy table into a shared store at boot

- **Trigger:** a schema consolidation replaces a table (S1 moved `planning_events` into `events`; C6 moved `planning_turns` and `design_executions` into `chat_turns`).
- **How:** a boot-time migration after `bootSchema`, gated on the legacy table existing rather than on a marker, so rows an older build wrote after a downgrade are moved on the next upgrade. Copy in bounded statements that can be re-run (upsert, or update only unconverted rows), verify by count before renaming, rename to `<name>_legacy` in one transaction, drop foreign keys and unique indexes that point at or sit on the legacy table, and record a `schema_markers` row. Stop the old schema text and migrations from recreating the table.
- **Verify:** test fresh, legacy, re-run, interrupted and after-downgrade databases. Then boot the previous build on a copy of the live `pgdata`, boot the new build on a copy of that, compare `/api/snapshot` and the affected detail endpoints, SIGKILL one boot mid-copy and reboot. Delete the copies afterwards.
- **Recurs:** with every storage unification step; drop the `_legacy` table one release later.

### PGlite aborts at boot (`RuntimeError: Aborted()` at `starting: open database`)

- **Trigger:** an unclean stop (SIGKILL, crash, power loss) or two processes on one `DATA_DIR`. Seen twice on 2026-11-11.
- **Diagnose:** open a *copy* of `.data/pgdata` with PGlite `{ debug: 1 }` to see the real Postgres message instead of the WASM abort. Check `autopilot.lock` and `ps` for a second API process.
- **Fix:** if a process was doubled up, stop everything and start once. If it is a broken checkpoint, back up `pgdata`, then run `pg_resetwal -f` (native tools matching `PG_VERSION`), dedupe primary keys, clear `pgdata/postgresql.conf`, and run `db:maintenance`. See the first entry above.
- **Prevent:** stop the API with SIGTERM and let it close the database. Never run `AUTOPILOT_DB_RECOVERY=1` against the live database, because its settings persist in `postgresql.conf`.
- **Variant, a slow open rather than an abort:** after an unclean stop, `open database` can outlast the launcher's 45 s health wait, and every retry is killed before recovery finishes. Open it once with no time limit (`openDb()` in a script, `AUTOPILOT_DB_LOG=1`), then start normally. Seen 2026-11-15.

### Moving an API route to Rust

- **Trigger:** porting a route group from `apps/api` to `apps/server`, until the TypeScript API is gone (first done for routing on 2026-11-19).
- **How:** follow "Moving a route" in `docs/server.md`: port the handler and its domain module, add its requests to `apps/server/tests/parity.rs` as a group, record the TypeScript answers (`PARITY_RECORD=typescript`), make Rust match them, then delete the TypeScript handler, its HTTP tests and the code only it used (`tsc --noUnusedLocals`). Keep logic other TypeScript code still calls where it is. Break one message on purpose to see the parity test fail before trusting it. A write that the TypeScript side broadcasts on its event bus waits until `/api/stream` moves.
- **Watch:** a ported route exists only in Rust. A deliberate change to what it answers is re-recorded with `PARITY_RECORD=rust` and reviewed as a fixture diff; so is a change elsewhere that a route reports (a new built-in tool, plugin or default layout tab).
- **Check the error handler:** a route that sends `err.message` for a thrown `ZodError` answers with zod's whole issue list as JSON. Change it to the first issue's message on both sides before porting, as was done for MCP (#458) and memory; the Rust side gets that message from `ContractError::message()`.
- **Check what it announces:** a TypeScript write that emits on `store.bus` must publish the same message from Rust (`stream::publish`, or `store::append_chat` for a chat row), and the parity test's stream check should see it arrive.
- **Check number columns:** `float4` values (such as `ts_rank_cd`) must be read as text, because Node parses Postgres' text form and a widened float differs.

### Porting a contracts change to Rust

- **Trigger:** any change under `packages/contracts/src`, including one that arrives by merging `main` (first seen merging #297 on 2026-11-16).
- **How:** run `pnpm --filter @autopilot/contracts fixtures`, then `pnpm contracts:test`. The conformance test names every schema with no Rust counterpart and every case Rust answers differently; the constants test does the same for exported constants, and the prompts test for composed prompts. Port until all three pass, and `pnpm contracts:clippy` is clean. A new zod feature (as `z.looseObject` and keyed `z.record` were) goes into `crates/contracts/src/schema.rs`; probe zod for its exact messages first.
- **Watch:** if the generator throws "no conformance sample for regex", add a sample for the new pattern in `packages/contracts/scripts/conformance.ts`.
- **Recurs:** with every contract change until the API is in Rust (the worker is, since 2026-11-18).

### A forge push fails and the workstream stalls

- **Trigger:** a run ends with "The work is committed on <computer> but was not pushed" (seen 2026-11-19 with an expired token, 2026-11-22 with a missing `workflow` scope).
- **Diagnose:** the run's error carries git's own words; `select id, unpushed_runtime_id, unpushed_sha, unpushed_refused from workstreams where unpushed_runtime_id is not null;` shows who holds what and whether the refusal blocks runs. The commits are on the branch in `<worker data dir>/worktrees/<workstream>/home`.
- **Fix:** a refusal kind of `credential` or `workflow_scope` means reconnecting the forge with the right scopes; `rule` means a protected branch, hook or repository rule on the forge. Then **Try the push again**. Never discard while the holding computer still exists, or the work is lost to the workstream.
- **Recurs:** whenever forge credentials, scopes or repository rules change. A refusal the worker classifies as `other` that keeps repeating is a new kind to add to `push_refusal` in `apps/worker/src/workspace.rs`.

Other candidates to watch: harness CLI upgrades in the worker image (a changed stream format is a change in that harness's crate under `apps/worker/plugins`), token rotation, and bumping `gpui` (re-check the pinned helper crates and `docs/architecture/03-native-surfaces.md`).
