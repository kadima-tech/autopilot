import { spawnSync } from "node:child_process";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");

function binary(name) {
  return path.join(path.resolve(root, process.env.CARGO_TARGET_DIR || "target"), "debug", process.platform === "win32" ? `${name}.exe` : name);
}

function build(pkg, what) {
  const result = spawnSync("cargo", ["build", "--quiet", "-p", pkg], { cwd: root, stdio: "inherit" });
  if (result.error) {
    console.error(`[dev] could not run cargo to build the ${what}: ${result.error.message}`);
    return false;
  }
  return result.status === 0;
}

export const workerBinary = binary("autopilot-worker");
export const buildWorker = () => build("autopilot-worker", "worker");

export const serverBinary = binary("autopilot-server");
export const buildServer = () => build("autopilot-server", "server");
