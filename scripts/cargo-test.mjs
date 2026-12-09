#!/usr/bin/env node
// `cargo nextest run` when cargo-nextest is installed, else `cargo test`, with
// the same package arguments: `node scripts/cargo-test.mjs -p autopilot-server`.
//
// nextest runs every test binary at once (each test in its own process), so
// the server's suite of control-plane comparisons takes minutes instead of
// running one binary after another (`.config/nextest.toml`). Install it with
// `brew install cargo-nextest` or `cargo install cargo-nextest --locked`.
// Extra arguments after `--` go to the runner, e.g. a test name filter.

import { spawnSync } from "node:child_process";

const args = process.argv.slice(2);
const nextest = spawnSync("cargo", ["nextest", "--version"], { stdio: "ignore" }).status === 0;
if (!nextest) console.error("cargo-nextest is not installed; running cargo test, one test binary at a time.");
const command = nextest ? ["nextest", "run", ...args] : ["test", ...args];
const run = spawnSync("cargo", command, { stdio: "inherit" });
process.exit(run.status ?? 1);
