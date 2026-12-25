import { renameSync, writeFileSync } from "node:fs";
import { startApi } from "./harness";

const ready = process.argv[2]!;
const api = await startApi();
writeFileSync(`${ready}.draft`, api.dataDir);
renameSync(`${ready}.draft`, ready);
setInterval(() => {}, 60_000);
