import "./env-bootstrap";
import { existsSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { openDb } from "./db";
import { backfillAttachmentBlobs, configureAttachmentStore } from "./domain/attachments";

/**
 * Offline database maintenance.
 *
 * Boot does more than touch the database — it rebuilds every workstream
 * projection, seeds, starts services — so a database that is too large to
 * upgrade cannot be repaired by starting the app. This opens the store, applies
 * the schema, moves attachment bytes out to disk and exits. Run it with the app
 * stopped:
 *
 *   AUTOPILOT_DB_LOG=1 pnpm --filter @autopilot/api db:maintenance
 */
/**
 * Default to the install at the repository root.
 *
 * `pnpm --filter` runs with the package as cwd, so a plain ".data" pointed at
 * apps/api/.data — a fresh empty database that reported success while the real
 * one was never opened. Resolving from this file, not the process cwd, keeps the
 * "which database?" question out of it.
 */
const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const configuredDir = process.env.DATA_DIR?.trim();
// A relative DATA_DIR is relative to the repository, not to this package: the
// command runs with apps/api as cwd, so "./.data" used to mean apps/api/.data.
const DATA_DIR = path.resolve(
  configuredDir && configuredDir.length > 0 ? path.resolve(REPO_ROOT, configuredDir) : path.join(REPO_ROOT, ".data"),
);

async function main(): Promise<void> {
  process.env.AUTOPILOT_DB_LOG ??= "1";
  // openDb reads DATA_DIR itself and resolves it against the cwd (apps/api).
  process.env.DATA_DIR = DATA_DIR;
  configureAttachmentStore(DATA_DIR);
  console.log(`[maintenance] data dir ${DATA_DIR}`);

  // Never silently create a database: an empty one succeeds and looks like a
  // repair while the install you meant to fix is untouched.
  if (!existsSync(path.join(DATA_DIR, "pgdata")) && process.env.AUTOPILOT_ALLOW_NEW_DB !== "1") {
    throw new Error(
      `No database at ${DATA_DIR}. Point DATA_DIR at the install you want to maintain ` +
        `(the desktop app uses <repo>/.data). Set AUTOPILOT_ALLOW_NEW_DB=1 to create one.`,
    );
  }

  const db = await openDb();
  console.log("[maintenance] schema ready; moving attachments out of the database");

  const moved = await backfillAttachmentBlobs(db, (message) => console.log(`[maintenance] ${message}`));
  console.log(`[maintenance] done: ${moved} attachment(s) moved to disk`);

  // Rebuild indexes and reclaim space. A corrupt index page survives a restart
  // and aborts whichever query touches it — the app rebuilds projections at boot,
  // so that is usually the one. REINDEX rewrites them from the heap.
  console.log("[maintenance] reindexing");
  const database = await db.one<{ name: string }>(`select current_database() as name`);
  await db.exec(`REINDEX DATABASE "${database?.name ?? "postgres"}"`);
  console.log("[maintenance] reindexed");

  console.log("[maintenance] vacuuming");
  await db.exec("VACUUM (ANALYZE)");
  console.log("[maintenance] vacuumed");

  // Nothing is running, so this is the safe moment to write a checkpoint: it
  // truncates the WAL that every start had to replay, which is what made an
  // unclean kill so expensive.
  console.log("[maintenance] checkpointing so the next start does not replay the WAL");
  await db.exec("CHECKPOINT");
  console.log("[maintenance] checkpoint written");

  await db.close();
}

main().catch((error) => {
  console.error("[maintenance] failed:", error instanceof Error ? error.stack : error);
  process.exit(1);
});
