#!/usr/bin/env node
/**
 * Launch Electron with a clean environment.
 *
 * The DSH/agent runtime and some Node wrappers export ELECTRON_RUN_AS_NODE=1.
 * That variable makes the Electron binary behave like plain Node, which is the
 * last thing a GUI launch wants, so strip it (and its console-attach sibling)
 * before spawning.
 */
import { spawn } from "node:child_process";
import { existsSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";

const desktopDir = path.resolve(import.meta.dirname, "..");
const require = createRequire(path.join(desktopDir, "package.json"));
const electron = require("electron");

if (typeof electron !== "string" || !existsSync(electron)) {
  console.error(
    "[desktop] Electron runtime is missing. Run `pnpm install` (or `pnpm rebuild electron`) first.",
  );
  process.exit(1);
}

const env = { ...process.env };
delete env.ELECTRON_RUN_AS_NODE;
delete env.ELECTRON_NO_ATTACH_CONSOLE;

// Escape hatch for restricted sandboxes or unusual display setups, e.g.
// AUTOPILOT_ELECTRON_ARGS="--no-sandbox --remote-debugging-port=9223".
const extraArgs = (process.env.AUTOPILOT_ELECTRON_ARGS ?? "")
  .split(/\s+/)
  .map((arg) => arg.trim())
  .filter(Boolean);

const child = spawn(electron, [".", ...extraArgs, ...process.argv.slice(2)], {
  cwd: desktopDir,
  env,
  stdio: "inherit",
});

child.on("exit", (code, signal) => {
  if (signal) process.kill(process.pid, signal);
  else process.exit(code ?? 0);
});
