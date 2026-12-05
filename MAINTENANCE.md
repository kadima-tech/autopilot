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
- **Fix:** if a process was doubled up, stop everything and start once. If it is a broken checkpoint, back up `pgdata`, then run `pg_resetwal -f` (native tools matching `PG_VERSION`), dedupe primary keys, clear `pgdata/postgresql.conf`, and run `db:maintenance`.
- **Prevent:** stop the API with SIGTERM and let it close the database. Never run `AUTOPILOT_DB_RECOVERY=1` against the live database, because its settings persist in `postgresql.conf`.
- **Variant, a slow open rather than an abort:** after an unclean stop, `open database` can outlast the launcher's 45 s health wait, and every retry is killed before recovery finishes. Open it once with no time limit (`openDb()` in a script, `AUTOPILOT_DB_LOG=1`), then start normally. Seen 2026-11-15.

### The deployed API keeps disappearing (restart loop on the swarm)

- **Trigger:** the native app and workers lose the control plane every few minutes. Seen 2026-12-02 on the home swarm: from outside, `/api/health` slowed to 1–3 s and then refused connections for 40–50 s about every 2.5 minutes, and in between `/api/updates` answered 502 "the control plane is starting or restarting" while health stayed 200 (the TypeScript child restarting under autopilot-server). No new image was deployed in that window, so it was not autodeploy.
- **Diagnose:** `docker service ps autopilot_autopilot-api --no-trunc` (exit codes, "OOMKilled", task churn), `docker service logs --since 1h autopilot_autopilot-api | grep -E '\[server\]|fatal|heap|exited'`, and `docker stats` on the labelled node. From any machine, poll `/api/health` (Rust) and `/api/updates` (TypeScript, 401 when up) to tell a container restart (both fail) from a child restart (502 only).
- **Fix, when the logs show OOM kills or a heap limit:** give the API container room. Since autopilot-server joined the image (#736) the container holds Rust, the TypeScript API (heap capped by `NODE_OPTIONS` at 384 MB) and git; idle on an empty database that was about 375 MB with tsx's CLI and 210 MB with its loader. Set `AUTOPILOT_API_MEMORY` to 1G (the stack's default now) and redeploy.
- **Temporary:** the home swarm's stack sets `AUTOPILOT_API_MEMORY=1G` (2026-12-03) only while the TypeScript API runs beside autopilot-server. Once the API is fully in Rust and the TypeScript child is gone, lower it to what the Rust server measures, and drop `NODE_OPTIONS`.
- **Prevent:** when the container gains a process or the heap cap rises, raise the memory limit with it. Measure the process tree's RSS locally (`ps -axo pid,ppid,rss,command`) before and after.

### Moving an API route to Rust

- **Trigger:** porting a route group from `apps/api` to `apps/server`, until the TypeScript API is gone (first done for routing on 2026-11-19).
- **How:** follow "Moving a route" in `docs/server.md`: port the handler and its domain module, add its requests as a group in the area's own `apps/server/tests/parity_<area>.rs` (the harness is `tests/support/parity.rs`), record the TypeScript answers (`PARITY_RECORD=typescript`), make Rust match them, then delete the TypeScript handler, its HTTP tests and the code only it used (`tsc --noUnusedLocals`). Keep logic other TypeScript code still calls where it is. Break one message on purpose to see the parity test fail before trusting it. A write that the TypeScript side broadcasts on its event bus waits until `/api/stream` moves.
- **Watch:** a ported route exists only in Rust. A deliberate change to what it answers is re-recorded with `PARITY_RECORD=rust` and reviewed as a fixture diff; so is a change elsewhere that a route reports (a new built-in tool, plugin or default layout tab).
- **Check the error handler:** a route that sends `err.message` for a thrown `ZodError` answers with zod's whole issue list as JSON. Change it to the first issue's message on both sides before porting, as was done for MCP (#458) and memory; the Rust side gets that message from `ContractError::message()`.
- **Check what it announces:** a TypeScript write that emits on `store.bus` must publish the same message from Rust (`stream::publish`, or `store::append_chat` for a chat row), and the parity test's stream check should see it arrive.
- **Check what TypeScript holds in memory:** registry state a read needs (trackers, forges, a connection's auth) is published to the database rather than ported (`plugin_runtime`, `project_integrations.published`); every new writer to `project_integrations` calls `publishIntegrationViews`. Before publishing more, check whether the rule is already a contract over what is published (a ticket's delivery was). A Rust reader that names harnesses (labels, the resolver) calls `plugins::refresh_harness_registry` first, or it sees an empty registry. A workstream event goes through `store::append_workstream`, which takes the same advisory lock and projection as TypeScript.
- **Run the parity tests unsandboxed:** the TypeScript child reaches the embedded database over a unix socket a sandbox blocks (ENOENT). Parallel ports each need their own `CARGO_TARGET_DIR`; a shared one swaps `target/debug/autopilot-server` and the contracts build between checkouts.
- **Check what is shared in memory:** a TypeScript in-memory table several callers use (the worker hub's leases: claiming, completing, the git endpoint, cancelling) is never copied into Rust. Make its database rows the only copy first, every transition one statement whose `where` says when it may happen (`lease-fence.ts`: a fence wants an unexpired active row, an expiry an expired one), so the row lock settles races between the processes; then move ownership one step at a time (`domain/lease_fence.rs`) and race the two sides in a test. Keep the old path behind a switch (`AUTOPILOT_WORKER_HUB`) and hold both to one parity test; a narrow link (`domain/worker_hub.rs` ↔ `worker-hub-link.ts`) carries what still lives in one process's memory.
- **Split a route by what each answer needs:** when only some inputs need TypeScript's memory or a plugin (a checkout lease's git token, a forge comparison, a mirror write the TypeScript `RepoManager` serialises), the Rust handler answers the rest and hands the request to `proxy::forward` unchanged, before it has written anything, so the TypeScript handler answers exactly as before (`routes/git.rs`, `domain/diffs.rs`). Its parity test checks `x-autopilot-served-by` per step, so a case that silently falls back is caught.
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

### CI's clippy flags a lint the local toolchain does not

- **Trigger:** `server-rust` (or another Rust job) fails only at its clippy step, on code whose tests passed. CI installs the newest stable toolchain (`dtolnay/rust-toolchain@stable`), so a lint new or newly default-on there fails `-D warnings` before anyone's machine has it. Seen three times on 2026-12-04/05: `result_large_err` (a `Result<_, Response>` error), and `drain_collect` (`v.drain(..).collect()` in a test).
- **How:** run clippy locally with the lints CI's version enforces turned on: `cargo clippy -p autopilot-server --all-targets -- -D warnings -W clippy::result_large_err -W clippy::unnecessary_mut_passed -W clippy::drain_collect`, adding the new lint by name. Fix the code rather than allowing the lint: box a large error (`Box<Response>`, unboxed by the caller), `std::mem::take` instead of draining into a new collection. Check `--all-targets`, since tests are linted too.
- **Recurs:** with each stable release (every six weeks); add each new lint to the command above.

## Maintenance log

- **2026-12-05:** added cargo-nextest for the Rust suites (`.config/nextest.toml`, `scripts/cargo-test.mjs`, used by `pnpm server:test` and `contracts:test` when installed). The server suite went from about 633 s of serial test time to about 130 s on a 14-core Mac. Tried counting each control-plane test as two threads to ease load: 228 s and no fewer flakes, so it was dropped.
- **2026-12-05:** fixed CI clippy failures on #852 and #853 (`result_large_err`, `drain_collect`), and a test harness race where a test server lost its port to a parallel test and waited out the ten-minute health deadline (it now starts again on another port).
