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

## Recurring Patterns

_None yet._
