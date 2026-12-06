# Maintenance

Runbooks for problems that come back, and what to re-check when a dependency
the code leans on changes.

## Upgrading GPUI

Window capture (`autopilot_ui::harness::capture`) copies the frame GPUI
rendered out of the window's Metal layer, so screenshots work on a locked
screen. It **depends on GPUI 0.2.2 internals** (`apps/native/ui/src/harness/layer.rs`):
the content view's layer is the `CAMetalLayer` GPUI renders into; sending the
view `displayLayer:` runs GPUI's frame callback synchronously
(`src/platform/mac/window.rs`, `display_layer`), which is what draws a frame
while the display link is stopped; the renderer takes `nextDrawable` from that
layer, which a subclass set on the one layer records. None of this is public
API.

On any GPUI upgrade, run
`cargo run -p autopilot-ui --example web_preview -- --capture /tmp/a.png --capture-hidden`
and the same for `autopilot-chat --example transcript`; both must print
`captured` with a non-blank measurement, then repeat on a locked Mac. Newer
GPUI has `Window::render_to_image`, which renders the scene to an offscreen
texture; when the pinned version has it, replace `harness/layer.rs` with it and
delete the layer subclass. Re-check the pinned macOS helper crates (`objc`,
`core-graphics`, `image`, `raw-window-handle`) against what `gpui` links.

## Recurring patterns

### Moving a legacy table into a shared store at boot

- **Trigger:** a schema consolidation replaces a table (S1 moved `planning_events` into `events`; C6 moved `planning_turns` and `design_executions` into `chat_turns`).
- **How:** a boot-time migration after `bootSchema`, gated on the legacy table existing rather than on a marker, so rows an older build wrote after a downgrade are moved on the next upgrade. Copy in bounded statements that can be re-run (upsert, or update only unconverted rows), verify by count before renaming, rename to `<name>_legacy` in one transaction, drop foreign keys and unique indexes that point at or sit on the legacy table, and record a `schema_markers` row. Stop the old schema text and migrations from recreating the table.
- **Verify:** test fresh, legacy, re-run, interrupted and after-downgrade databases. Then boot the previous build on a copy of the live `pgdata`, boot the new build on a copy of that, compare `/api/snapshot` and the affected detail endpoints, SIGKILL one boot mid-copy and reboot. Delete the copies afterwards.
- **Recurs:** with every storage unification step; drop the `_legacy` table one release later.

### PGlite aborts at boot (`RuntimeError: Aborted()` at `starting: open database`)

- **Trigger:** an unclean stop (SIGKILL, crash, power loss) or two processes on one `DATA_DIR`. Seen twice on 2026-11-11.
- **Diagnose:** open a *copy* of `.data/pgdata` with PGlite `{ debug: 1 }` to see the real Postgres message instead of the WASM abort. Check `autopilot.lock` and `ps` for a second API process.
- **Fix:** if a process was doubled up, stop everything and start once. If it is a broken checkpoint, back up `pgdata`, then run `pg_resetwal -f` (native tools matching `PG_VERSION`), dedupe primary keys, clear `pgdata/postgresql.conf`, and start the server once, which runs the migrations.
- **Prevent:** stop the API with SIGTERM and let it close the database. Never run `AUTOPILOT_DB_RECOVERY=1` against the live database, because its settings persist in `postgresql.conf`.
- **Variant, a slow open rather than an abort:** after an unclean stop, `open database` can outlast the launcher's 45 s health wait, and every retry is killed before recovery finishes. Open it once with no time limit (`openDb()` in a script, `AUTOPILOT_DB_LOG=1`), then start normally. Seen 2026-11-15.

### The deployed API keeps disappearing (restart loop on the swarm)

- **Trigger:** the native app and workers lose the control plane every few minutes. Seen 2026-12-02 on the home swarm: from outside, `/api/health` slowed to 1–3 s and then refused connections for 40–50 s about every 2.5 minutes, and in between `/api/updates` answered 502 "the control plane is starting or restarting" while health stayed 200 (the TypeScript child restarting under autopilot-server). No new image was deployed in that window, so it was not autodeploy.
- **Diagnose:** `docker service ps autopilot_autopilot-api --no-trunc` (exit codes, "OOMKilled", task churn), `docker service logs --since 1h autopilot_autopilot-api | grep -E '\[server\]|fatal|heap|exited'`, and `docker stats` on the labelled node. From any machine, poll `/api/health` (Rust) and `/api/updates` (TypeScript, 401 when up) to tell a container restart (both fail) from a child restart (502 only).
- **Fix, when the logs show OOM kills or a heap limit:** give the API container room. Since autopilot-server joined the image (#736) the container holds Rust, the TypeScript API (heap capped by `NODE_OPTIONS` at 384 MB) and git; idle on an empty database that was about 375 MB with tsx's CLI and 210 MB with its loader. Set `AUTOPILOT_API_MEMORY` to 1G (the stack's default now) and redeploy.
- **Temporary:** the home swarm's stack sets `AUTOPILOT_API_MEMORY=1G` (2026-12-03) for the TypeScript API that ran beside autopilot-server. That child is gone (2026-12-05); the container now holds the Rust server, the built-in plugin host (one Node process) and git. Measure it on the swarm, lower the limit to fit, and drop `NODE_OPTIONS`.
- **Prevent:** when the container gains a process or the heap cap rises, raise the memory limit with it. Measure the process tree's RSS locally (`ps -axo pid,ppid,rss,command`) before and after.

### Changing a route the parity recordings hold

- **Trigger:** a deliberate change to what a route, command or live scenario answers, or a change elsewhere that one reports (a new built-in tool, plugin or default layout tab). Every route was ported from `apps/api` to `apps/server` and held to the TypeScript answers (2026-11-19 to 2026-12-05); the TypeScript API is gone, so the recordings are the reference now.
- **How:** re-record with `PARITY_RECORD=rust` (`PARITY_RECORD_GROUPS=<group>` or `live/<name>` narrows it; "Changing a route" in `docs/server.md`) and review the fixture diff as the change clients will see. A diff nobody intended is a regression. Break one message on purpose to see a new group fail before trusting it.
- **Check what it announces:** a write a client must see publishes on the stream in its transaction (`stream::publish`, `store::append_chat`, `store::append_workstream`).
- **Check number columns:** `float4` values (such as `ts_rank_cd`) are read as text, because Node parsed Postgres' text form and a widened float differs from the recording.
- **Run the parity tests unsandboxed:** the built-in plugin host reaches the embedded database over a unix socket a sandbox blocks (ENOENT). Parallel checkouts each need their own `CARGO_TARGET_DIR`.

### Porting a contracts change to Rust

- **Trigger:** any change under `packages/contracts/src`, including one that arrives by merging `main` (first seen merging #297 on 2026-11-16).
- **How:** run `pnpm --filter @autopilot/contracts fixtures`, then `pnpm contracts:test`. The conformance test names every schema with no Rust counterpart and every case Rust answers differently; the constants test does the same for exported constants, and the prompts test for composed prompts. Port until all three pass, and `pnpm contracts:clippy` is clean. A new zod feature (as `z.looseObject` and keyed `z.record` were) goes into `crates/contracts/src/schema.rs`; probe zod for its exact messages first.
- **Watch:** if the generator throws "no conformance sample for regex", add a sample for the new pattern in `packages/contracts/scripts/conformance.ts`.
- **Recurs:** with every contract change while TypeScript reads the contracts (the plugins and the built-in plugin host).

### A forge push fails and the workstream stalls

- **Trigger:** a run ends with "The work is committed on <computer> but was not pushed" (seen 2026-11-19 with an expired token, 2026-11-22 with a missing `workflow` scope).
- **Diagnose:** the run's error carries git's own words; `select id, unpushed_runtime_id, unpushed_sha, unpushed_refused from workstreams where unpushed_runtime_id is not null;` shows who holds what and whether the refusal blocks runs. The commits are on the branch in `<worker data dir>/worktrees/<workstream>/home`.
- **Fix:** a refusal kind of `credential` or `workflow_scope` means reconnecting the forge with the right scopes; `rule` means a protected branch, hook or repository rule on the forge. Then **Try the push again**. Never discard while the holding computer still exists, or the work is lost to the workstream.
- **Recurs:** whenever forge credentials, scopes or repository rules change. A refusal the worker classifies as `other` that keeps repeating is a new kind to add to `push_refusal` in `apps/worker/src/workspace.rs`.

Other candidates to watch: harness CLI upgrades in the worker image (a changed stream format is a change in that harness's crate under `apps/worker/plugins`), token rotation, and bumping `gpui` (re-check the pinned helper crates and `docs/architecture/03-native-surfaces.md`).

### CI's clippy flags a lint the local toolchain does not

- **Trigger:** `server-rust` (or another Rust job) fails only at its clippy step, on code whose tests passed. CI installs the newest stable toolchain (`dtolnay/rust-toolchain@stable`), so a lint new or newly default-on there fails `-D warnings` before anyone's machine has it. Seen three times on 2026-12-04/05: `result_large_err` (a `Result<_, Response>` error), and `drain_collect` (`v.drain(..).collect()` in a test).
- **How:** run clippy locally with the lints CI's version enforces turned on: `cargo clippy -p autopilot-server --all-targets -- -D warnings -W clippy::result_large_err -W clippy::unnecessary_mut_passed -W clippy::drain_collect`, adding the new lint by name. Fix the code rather than allowing the lint: box a large error (`Box<Response>`, unboxed by the caller), `std::mem::take` instead of draining into a new collection. Check `--all-targets`, since tests are linted too.
- **Recurs:** with each stable release (every six weeks); add each new lint to the command above.
### Moving a built-in plugin's server half to native Rust

- **Trigger:** retiring a built-in plugin from the Node plugin host (`apps/plugin-host`). Done for the harness plugins, the CI responder, discovery, technical debt, review and the canvas (2026-12-06).
- **How:** port its domain module into `apps/server/src/plugins/<name>.rs` behind port traits, so its TypeScript tests become Rust tests against in-memory fakes. Register it in `plugins/native.rs` (`NativePlugin`: workflow bindings and the handler). Make its routes server routes and its timers tasks started in `main.rs`, each a no-op while the plugin is disabled (`plugin_enabled`). Set the manifest's server half to `{ "runtime": "native", "api": 1 }`. Delete `server.ts`, its `package.json`/`tsconfig.json`, the host modules only it imported (repeat the importer walk until nothing is orphaned) and any host↔server bridge only it used. Refresh the lockfile with `pnpm install --offline`.
- **Check:** walk the host's imports from its real entry points only (`host-process.ts`, `test-setup.ts`, the remaining `server.ts` entries), by full path: a module kept alive only by its own test is orphaned too. Before deleting a test, make sure the Rust side has the check it made. When `docs/api` names a schema the plugin's TypeScript types supplied (`x-generated: typescript`), move the old generated definition into the area file's `components.schemas`, or `docs:generate` fails. A host test or portal test that used the plugin as its example of a Fastify route needs another plugin's route.
- **Recurs:** once per built-in plugin until the Node host is gone.

## Maintenance log

- **2026-12-05:** added cargo-nextest for the Rust suites (`.config/nextest.toml`, `scripts/cargo-test.mjs`, used by `pnpm server:test` and `contracts:test` when installed). The server suite went from about 633 s of serial test time to about 130 s on a 14-core Mac. Tried counting each control-plane test as two threads to ease load: 228 s and no fewer flakes, so it was dropped.
- **2026-12-05:** fixed CI clippy failures on #852 and #853 (`result_large_err`, `drain_collect`), and a test harness race where a test server lost its port to a parallel test and waited out the ten-minute health deadline (it now starts again on another port).
- **2026-12-05:** removed the TypeScript API from autopilot-server: no child process, no `AUTOPILOT_WORKER_HUB`/`STREAM`/`PLUGIN_HOST`/`LEGACY` switches (now ignored with a log line), no hub link and no forwarding; unknown routes answer Fastify's 404. The parity tests run one Rust side against the recordings; three live transcripts (`seed`, `hub-relays`, `grounding-verify`) were recorded from Rust. Ported the four planning routes nothing had moved (`GET`/`POST /api/projects/:id/planning`, `…/planning/canvas`, `PUT …/planning/settings`, recorded from the TypeScript API at the base commit), and the built-in host now forwards requests no plugin registered to the server, which the canvas plugin's `app.inject` calls need. The docs portal no longer reads `apps/api` routes or `PORTED`, finds the worker socket from `ws::accept`, and its contract tests no longer check the removed internal links. An unparseable JSON body is refused with Fastify's `FST_ERR_CTP_INVALID_JSON_BODY` answer (`http::fastify_error`), and zod issues from a contract carry `values`, `origin`, `minimum`/`maximum` and `inclusive` as zod wrote them.
- **2026-12-06:** deleted `apps/api`. What the plugin host still runs moved to `apps/plugin-host` (`@autopilot/plugin-host`): the built-in plugins' process, the installed plugins' process and the TypeScript modules the plugins import, 236 of its 310 files; the server, routes, seeds, the `db:*` and `design:self-review` scripts and the tests of removed code went with the rest. `db:export-to-postgres` and `db:maintenance` read the WebAssembly database and could not open the native engine's, so moving a local install to a server has no tool now (docs/deployment.md). Retired the stream messages only the TypeScript API acted on (`runtime-control` `approved`/`limit`/`disconnect`/`push-vault`, `ticket-access`, `plugins-changed`); the docs portal reads `is_public_route` from `apps/server/src/auth.rs`. The live recordings no longer carry this machine's API URL, checkout path or platform (masked as `<server>`, `<repo>`, `<host>`).
- **2026-12-06:** cut `apps/plugin-host` to what the plugin host runs: 97 files (about 24k lines of source and their tests) that only the deleted TypeScript API reached, found by walking imports from `host-process.ts`, `plugin-process.mjs` and the plugins. Tests that drove the removed `CommandService` were dropped; the Rust server's own tests cover those commands. Response types the API reference still names (`InitiativeView`, `WorkstreamStateBrief`, `AppVersion`) moved to `packages/contracts`; Rust module docs that named a deleted file now name it under `apps/api`, where its history is.
- **2026-12-06:** the harness plugins became the first native built-ins. A manifest's `server.runtime` (`node`, the default, or `native`, built-in only and with no `entry`) says where its server half runs; the server registers a native one's `definition.json` itself and the Node host leaves it out. The seven harness plugins lost their `server.ts`, `definition.ts`, `package.json` and `tsconfig.json`. Both test setups read the definitions through `@autopilot/contracts/builtin-harnesses`. Five parity recordings were re-recorded; only the harness manifests' `server` field changed.
- **2026-12-06:** the CI responder became a native built-in (`apps/server/src/plugins/ci_responder.rs`, behind the `NativePlugin` registry in `plugins/native.rs`): its `ci.status_changed` handlers, the `POST /api/hooks/ci` webhook (now a server route, 404 while the plugin is off), the backup poll and the red-branch listener. Its 41 TypeScript tests became Rust tests against in-memory ports. Deleted `plugins/ci-responder/server.ts` and its package, the host's `ci-responder`, `ci-observation`, `ci-store`, `repository-ci` and `repository-freshness` modules (the last three already ported, now unimported), and the host's `commands.execute`/`tasks.start`/`ci.branchFailed` bridges.
- **2026-12-06:** discovery became a native built-in: `apps/server/src/plugins/discovery.rs` (the `ticket.ready` handler, the package snapshot, the turn result and the record) and `discovery_assess.rs` (the pure judgement; its TypeScript tests are 20 Rust tests now, and the harness-choice ones an integration test of `node_turn_harness`). `NativePlugin` gained turn handling (`turns`, `turn_result`). The node-turn harness check is shared in `task_worker::node_turn_harness`, beside a `check_worker_choice` the board's worker check now uses too, and `discovery_option` in the contracts builds a stored option for both discovery and `recorded_discovery`. Five parity recordings were re-recorded (the manifest's `server` field only); the node-turn and discovery-request recordings pass unchanged against the Rust handler.
- **2026-12-06:** technical debt became a native built-in (`apps/server/src/plugins/tech_debt.rs`). `NativePlugin` gained agent tools (`tools`, `tool_available`, `call_tool`; the plugin host owns them as `ToolOwner::Native`), agent instructions (`agents`) and `NativeStorage` over `plugin_storage`, keyed as the TypeScript plugin kept it so existing records still read. Shared on the way: `diffs::read_change_diff`/`forge_change_diff` (the lifecycle's changed paths use it too), `workstream_transcript`, `native::project_node`, `native::plugin_log` and `node_turns::enqueue_on_harness` (discovery uses the last three). The tests are an integration test (`tests/tech_debt.rs`); the host's orphaned `workstream-transcript.ts` went. Five parity recordings re-recorded for the manifest's `server` field only.
- **2026-12-06:** review became a native built-in: `apps/server/src/plugins/review_route.rs` (policy, glob, risk rules, classification and the router, pure) and `review.rs` (the workflow handler, the turn result and the forge through a `ReviewPorts` trait, with a fake in its tests). The audit log, policy and pending turns keep the TypeScript plugin's storage keys. The host's `change-diff.ts`, `node-harness.ts` and `task-worker.ts` were orphaned and went (the walk matches import basenames, so a same-named file in `packages/contracts` hid `node-harness.ts`; check a suspect by its full import path).
- **2026-12-06:** the canvas became a native built-in. The document model, operations, element tree and design-ticket helpers are in `crates/contracts/src/canvas.rs` and `canvas_design.rs` (the native Canvas view now takes its frame geometry and element vocabularies from there instead of copying them); the store (parts over 256 KB, per-key write lock, history migration) in `apps/server/src/plugins/canvas_store.rs` behind a `CanvasBackend` trait with an in-memory fake; the tools, agent instructions and capture cache in `plugins/canvas.rs`; the routes in `routes/canvas.rs`. Approval reuses `pin_approved_spec` through a new `design_stage::approve_design_proposal`, and capture reuses the grounding capture through `design_grounding::render_screen` (no step for the calling workstream's own checkout; a canvas agent has none). Storage keys are unchanged, so existing canvases read as they were. The host's `design-review.ts`, `design-artifacts.ts`, `design-tickets.ts`, `design-artifact-contract.ts`, `design-artifact-errors.ts`, `design-handoff.ts`, `project-task-start.ts` and `chat/turn-store.ts` were orphaned and went; the artifact-contract and reaches-engineering checks were ported to Rust tests first.
