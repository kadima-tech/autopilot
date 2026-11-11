import "./env-bootstrap";
import path from "node:path";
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
const DATA_DIR = path.resolve(process.env.DATA_DIR ?? ".data");

async function main(): Promise<void> {
  process.env.AUTOPILOT_DB_LOG ??= "1";
  configureAttachmentStore(DATA_DIR);
  console.log(`[maintenance] data dir ${DATA_DIR}`);

  const db = await openDb();
  console.log("[maintenance] schema ready; moving attachments out of the database");

  const moved = await backfillAttachmentBlobs(db, (message) => console.log(`[maintenance] ${message}`));
  console.log(`[maintenance] done: ${moved} attachment(s) moved to disk`);

  await db.close();
}

main().catch((error) => {
  console.error("[maintenance] failed:", error instanceof Error ? error.stack : error);
  process.exit(1);
});
