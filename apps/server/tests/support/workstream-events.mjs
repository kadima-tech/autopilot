import readline from "node:readline";
import { connectPg } from "../../../plugin-host/src/db/index.ts";
import { EventStore } from "../../../plugin-host/src/domain/store.ts";

// Appends what each stdin line asks for through the TypeScript EventStore and answers `ok` or `error: …`.
const [url] = process.argv.slice(2);
const db = connectPg(url);
const store = new EventStore(db);
console.log("ready");
for await (const line of readline.createInterface({ input: process.stdin })) {
  const { workstreamId, events, actorId } = JSON.parse(line);
  try {
    await store.append(workstreamId, events, actorId);
    console.log("ok");
  } catch (error) {
    console.log(`error: ${error instanceof Error ? error.message : String(error)}`);
  }
}
await db.close();
