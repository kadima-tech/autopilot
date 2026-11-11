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

## Recurring Patterns

None yet. Candidates to watch: embedded-database aborts after unclean shutdowns, harness CLI upgrades in the worker image, token rotation, and bumping `gpui` (re-check the pinned helper crates and `docs/architecture/03-native-surfaces.md`).
