/*
 * The Rust binaries the dev scripts start: the worker (apps/worker) and the
 * control plane (apps/server). Each is built with cargo before it is started,
 * so a restart always runs the current source.
 */

import { spawnSync } from "node:child_process";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");

function binary(name) {
  return path.join(root, "target", "debug", process.platform === "win32" ? `${name}.exe` : name);
}

/** Build one package; false (with cargo's own output already printed) when it does not compile. */
function build(pkg, what) {
  const result = spawnSync("cargo", ["build", "--quiet", "-p", pkg], { cwd: root, stdio: "inherit" });
  if (result.error) {
    console.error(`[dev] could not run cargo to build the ${what}: ${result.error.message}`);
    return false;
  }
  return result.status === 0;
}

/** The worker binary this checkout builds. `scripts/native.mjs` finds a running worker by it. */
export const workerBinary = binary("autopilot-worker");
export const buildWorker = () => build("autopilot-worker", "worker");

/** The control plane: owns the port and the database, and runs the TypeScript API behind it. */
export const serverBinary = binary("autopilot-server");
export const buildServer = () => build("autopilot-server", "server");
