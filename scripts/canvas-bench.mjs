#!/usr/bin/env node
// Drives the canvas with AUTOPILOT_CANVAS_BENCH=1 (apps/native/plugins/canvas/src/bench.rs); needs no input, so it runs with the screen locked.
//
//   node scripts/canvas-bench.mjs <api url> <project id> [path to autopilot-engineering]

import { spawn } from "node:child_process";
import { mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";

const [api, project, binary = "target/debug/autopilot-engineering"] = process.argv.slice(2);
if (!api || !project) {
  console.error("usage: node scripts/canvas-bench.mjs <api url> <project id> [binary]");
  process.exit(2);
}

// In the saved state, so the window opens on the Canvas before the control plane answers.
const workspace = await (await fetch(`${api}/api/workspace`)).json();
if (!workspace.layout?.views?.some((view) => view.contribution === "autopilot.canvas/view")) {
  console.error("the workspace layout has no Canvas view; add autopilot.canvas/view to it first");
  process.exit(1);
}
const dir = mkdtempSync(path.join(tmpdir(), "canvas-bench-"));
const state = path.join(dir, "state.json");
writeFileSync(state, JSON.stringify({ projectId: project, openProjects: [project], screen: "canvas", workspace }));

const app = spawn(binary, ["--api", api, "--state", state, "--screen", "canvas", "--window-size", "1440x900", "--capture-hidden"], {
  env: { ...process.env, AUTOPILOT_CANVAS_BENCH: "1" },
  stdio: ["ignore", "ignore", "pipe"],
});
const timeout = setTimeout(() => finish("the run did not finish within 3 minutes", 1), 180_000);
let buffer = "";
app.stderr.on("data", (chunk) => {
  buffer += chunk;
  let newline;
  while ((newline = buffer.indexOf("\n")) >= 0) {
    const line = buffer.slice(0, newline);
    buffer = buffer.slice(newline + 1);
    if (!line.startsWith("[canvas bench]")) continue;
    console.log(line);
    if (line === "[canvas bench] done") finish(null, 0);
  }
});
app.on("exit", (code) => finish(`the app exited (${code}) before the run finished`, 1));

function finish(error, status) {
  clearTimeout(timeout);
  app.removeAllListeners("exit");
  app.kill();
  rmSync(dir, { recursive: true, force: true });
  if (error) console.error(error);
  process.exit(status);
}
