#!/usr/bin/env node
// `cargo nextest run` when cargo-nextest is installed, else `cargo test`: `node scripts/cargo-test.mjs -p autopilot-server`.

import { spawnSync } from "node:child_process";

const args = process.argv.slice(2);
const nextest = spawnSync("cargo", ["nextest", "--version"], { stdio: "ignore" }).status === 0;
if (!nextest) console.error("cargo-nextest is not installed; running cargo test, one test binary at a time.");
const command = nextest ? ["nextest", "run", ...args] : ["test", ...args];
const run = spawnSync("cargo", command, { stdio: "inherit" });
process.exit(run.status ?? 1);
