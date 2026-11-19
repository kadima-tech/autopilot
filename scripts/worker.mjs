/*
 * The Rust worker (apps/worker) as the dev scripts start it: one binary,
 * built with cargo before it is started so a restart always runs the
 * current source.
 */

import { spawnSync } from "node:child_process";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");

/** The worker binary this checkout builds. `scripts/native.mjs` finds a running worker by it. */
export const workerBinary = path.join(root, "target", "debug", process.platform === "win32" ? "autopilot-worker.exe" : "autopilot-worker");

/** Build the worker; false (with cargo's own output already printed) when it does not compile. */
export function buildWorker() {
  const result = spawnSync("cargo", ["build", "--quiet", "-p", "autopilot-worker"], { cwd: root, stdio: "inherit" });
  if (result.error) {
    console.error(`[dev] could not run cargo to build the worker: ${result.error.message}`);
    return false;
  }
  return result.status === 0;
}
