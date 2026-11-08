import path from "node:path";
import Fastify from "fastify";
import cors from "@fastify/cors";
import { openDb } from "./db";
import { AppUpdater } from "./domain/app-update";
import { CommandService } from "./domain/commands";
import { RepoManager } from "./domain/repo-manager";
import { rebuildAllWorkstreams } from "./domain/projector";
import { EventStore } from "./domain/store";
import { WorkerHub } from "./domain/worker-hub";
import { registerRoutes } from "./routes";
import { ensureSeed } from "./seed";

const DATA_DIR = path.resolve(process.env.DATA_DIR ?? ".data");
const PORT = Number(process.env.PORT ?? 3001);

async function main() {
  const db = await openDb();
  const store = new EventStore(db);
  const repos = new RepoManager(DATA_DIR);
  const updates = await AppUpdater.create(DATA_DIR);
  const commands = new CommandService(db, store, repos, updates);
  const apiBaseUrl = process.env.AUTOPILOT_API_URL ?? `http://127.0.0.1:${PORT}`;
  const hub = new WorkerHub(db, store, commands, repos, apiBaseUrl);
  commands.attachHub(hub);

  await ensureSeed(db, repos, DATA_DIR);
  const rebuilt = await rebuildAllWorkstreams(db);
  if (rebuilt > 0) console.log(`[api] reconciled ${rebuilt} workstream projection(s) from the event log`);

  // Image attachments are sent inline as base64 with the command; the command
  // layer enforces the per-image and total limits.
  const app = Fastify({ logger: false, bodyLimit: 24 * 1024 * 1024 });
  await app.register(cors, { origin: true, exposedHeaders: ["x-idempotency-key"] });
  registerRoutes(app, { db, store, commands, repos, updates });

  await app.listen({ port: PORT, host: "127.0.0.1" });
  hub.attach(app.server);

  console.log(`[api] listening on http://127.0.0.1:${PORT}`);
  console.log(`[api] data dir ${DATA_DIR}`);

  const shutdown = async () => {
    hub.stop();
    await app.close();
    await db.close();
    process.exit(0);
  };
  process.on("SIGINT", shutdown);
  process.on("SIGTERM", shutdown);
}

main().catch((err) => {
  console.error("[api] fatal", err);
  process.exit(1);
});
