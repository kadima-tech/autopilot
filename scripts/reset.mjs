import { rmSync } from "node:fs";
import path from "node:path";

const dataDir = path.resolve(import.meta.dirname, "..", ".data");

if (!dataDir.endsWith(`${path.sep}.data`)) {
  console.error(`refusing to delete unexpected path: ${dataDir}`);
  process.exit(1);
}

rmSync(dataDir, { recursive: true, force: true });
console.log(`removed ${dataDir}`);
console.log("next start re-seeds the database and the demo repository");
