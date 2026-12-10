// Both halves register this object: the Rust server half embeds `harness.json` to offer it, the worker runs it.
import { readFileSync } from "node:fs";

export const echo = JSON.parse(readFileSync(new URL("./harness.json", import.meta.url), "utf8"));
