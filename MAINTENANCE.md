# Maintenance

## Maintenance Log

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

## Recurring Patterns

### PGlite aborts at boot (`RuntimeError: Aborted()` at `starting: open database`)

- **Trigger:** an unclean stop (SIGKILL, crash, power loss) or two processes on one `DATA_DIR`. Seen twice on 2026-11-11.
- **Diagnose:** open a *copy* of `.data/pgdata` with PGlite `{ debug: 1 }` to see the real Postgres message instead of the WASM abort. Check `autopilot.lock` and `ps` for a second API process.
- **Fix:** if a process was doubled up, stop everything and start once. If it is a broken checkpoint, back up `pgdata`, then run `pg_resetwal -f` (native tools matching `PG_VERSION`), dedupe primary keys, clear `pgdata/postgresql.conf`, and run `db:maintenance`. See the first entry above.
- **Prevent:** stop the API with SIGTERM and let it close the database. Never run `AUTOPILOT_DB_RECOVERY=1` against the live database, because its settings persist in `postgresql.conf`.

Other candidates to watch: harness CLI upgrades in the worker image, token rotation, and bumping `gpui` (re-check the pinned helper crates and `docs/architecture/03-native-surfaces.md`).
