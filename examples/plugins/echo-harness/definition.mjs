// The harness as the catalog describes it (`harness.json`). Both halves of
// the plugin register this same object: the control plane to offer it (the
// Rust server half embeds the file), the worker to run it. It is detected
// wherever Node is installed, which is everywhere a worker runs.
import { readFileSync } from "node:fs";

export const echo = JSON.parse(readFileSync(new URL("./harness.json", import.meta.url), "utf8"));
