import "./env-bootstrap";
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

/**
 * Inspect an install without opening it.
 *
 * When PGlite aborts during startup there is no JS stack to read — Emscripten
 * exits the process — so the only reliable evidence is what is on disk. This
 * prints that, and exits non-zero findings loudly.
 *
 *   pnpm --filter @autopilot/api db:inspect
 *   DATA_DIR=/abs/path pnpm --filter @autopilot/api db:inspect
 */
const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const configured = process.env.DATA_DIR?.trim();
const DATA_DIR = path.resolve(configured ? path.resolve(REPO_ROOT, configured) : path.join(REPO_ROOT, ".data"));
const PGDATA = path.join(DATA_DIR, "pgdata");

function sizeOf(target: string): number {
  try {
    const stat = statSync(target);
    if (!stat.isDirectory()) return stat.size;
    return readdirSync(target).reduce((total, entry) => total + sizeOf(path.join(target, entry)), 0);
  } catch {
    return 0;
  }
}

const mb = (bytes: number) => `${(bytes / 1024 / 1024).toFixed(1)}MB`;

console.log(`[inspect] data dir ${DATA_DIR}`);
if (!existsSync(PGDATA)) {
  console.log(`[inspect] no pgdata at ${PGDATA}`);
  process.exit(1);
}

console.log(`[inspect] pgdata size ${mb(sizeOf(PGDATA))}`);
for (const entry of readdirSync(PGDATA).sort()) {
  const full = path.join(PGDATA, entry);
  const stat = statSync(full);
  console.log(`[inspect]   ${entry}${stat.isDirectory() ? "/" : ` (${stat.size} bytes)`}`);
}

// Postgres records the version that created the cluster; a mismatch aborts.
const version = path.join(PGDATA, "PG_VERSION");
if (existsSync(version)) console.log(`[inspect] PG_VERSION ${readFileSync(version, "utf8").trim()}`);

// A left-over pid file from a killed process makes a fresh start refuse to run.
const pid = path.join(PGDATA, "postmaster.pid");
if (existsSync(pid)) {
  const [pidValue, dataDir, startTime] = readFileSync(pid, "utf8").split("\n");
  let alive = false;
  try {
    process.kill(Number(pidValue), 0);
    alive = true;
  } catch {
    alive = false;
  }
  console.log(`[inspect] postmaster.pid pid=${pidValue} started=${startTime ?? "?"} alive=${alive}`);
  console.log(`[inspect] postmaster.pid recorded data dir ${dataDir ?? "?"}`);
  if (!alive) console.log("[inspect] that pid is gone: the file is stale and can be removed");
}

const wal = path.join(PGDATA, "pg_wal");
if (existsSync(wal)) {
  const files = readdirSync(wal).filter((name) => name.startsWith("0000"));
  console.log(`[inspect] pg_wal ${files.length} segment(s), ${mb(sizeOf(wal))}`);
}

const base = path.join(PGDATA, "base");
if (existsSync(base)) console.log(`[inspect] base ${readdirSync(base).length} database(s), ${mb(sizeOf(base))}`);

// A backup directory next to pgdata is the fastest way back from corruption.
for (const candidate of ["pgdata.bak", "pgdata.backup", "backups"]) {
  if (existsSync(path.join(DATA_DIR, candidate))) console.log(`[inspect] found ${candidate} next to pgdata`);
}

console.log("[inspect] done");
