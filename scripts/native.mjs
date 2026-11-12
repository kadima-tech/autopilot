// Start the native app: attach to a running local stack (or start one with
// scripts/dev.mjs), build the GPUI binary, and run it against that stack.
// Nothing here touches the Tauri shell.
//
//   pnpm native [-- --screen projects --workstream ws_…]
//   pnpm native --release
//   AUTOPILOT_API_URL=https://autopilot.example AUTOPILOT_API_TOKEN=… pnpm native
import { spawn, spawnSync } from "node:child_process";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");
const manifest = path.join(root, "apps/native/Cargo.toml");
const apiPort = Number(process.env.PORT ?? 3001);
const webPort = Number(process.env.WEB_PORT ?? 5180);
const STARTUP_TIMEOUT_MS = 60_000;

const args = process.argv.slice(2).filter((arg) => arg !== "--");
const release = args.includes("--release");
const passthrough = args.filter((arg) => arg !== "--release");
const remote = process.env.AUTOPILOT_API_URL;
const api = remote ?? `http://127.0.0.1:${apiPort}`;
const web = process.env.AUTOPILOT_WEB_URL ?? remote ?? `http://127.0.0.1:${webPort}`;

async function healthy(origin) {
  try {
    const response = await fetch(`${origin}/api/health`, { signal: AbortSignal.timeout(1500) });
    return response.ok;
  } catch {
    return false;
  }
}

let stack = null;

function stopStack() {
  if (!stack || stack.exitCode !== null) return;
  // The supervisor runs in its own process group so one signal stops api, worker and web.
  try {
    process.kill(-stack.pid, "SIGTERM");
  } catch {
    stack.kill("SIGTERM");
  }
}

async function ensureStack() {
  if (remote) return;
  if (await healthy(web)) {
    console.log(`[native] attached to the running stack (${web})`);
    return;
  }
  if (await healthy(api)) {
    throw new Error(
      `The API is running on port ${apiPort} but the workbench on ${webPort} is not. Start the full stack with "pnpm dev" or stop the stray API.`,
    );
  }
  console.log("[native] starting the local stack (scripts/dev.mjs)…");
  stack = spawn(process.execPath, [path.join(root, "scripts/dev.mjs")], {
    cwd: root,
    env: process.env,
    stdio: "inherit",
    detached: true,
  });
  const deadline = Date.now() + STARTUP_TIMEOUT_MS;
  while (Date.now() < deadline) {
    if (stack.exitCode !== null) throw new Error(`the stack exited with code ${stack.exitCode}`);
    if (await healthy(web)) return;
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  throw new Error(`the stack did not become healthy within ${STARTUP_TIMEOUT_MS / 1000}s`);
}

function build() {
  const cargo = ["build", "--manifest-path", manifest, "-p", "autopilot-engineering"];
  if (release) cargo.push("--release");
  const result = spawnSync("cargo", cargo, { cwd: root, stdio: "inherit" });
  if (result.status !== 0) throw new Error("cargo build failed");
  return path.join(root, "apps/native/target", release ? "release" : "debug", "autopilot-engineering");
}

try {
  const binary = build();
  await ensureStack();
  const app = spawn(binary, ["--api", api, "--web", web, ...passthrough], {
    cwd: root,
    env: process.env,
    stdio: "inherit",
  });
  const quit = () => app.kill("SIGTERM");
  process.on("SIGINT", quit);
  process.on("SIGTERM", quit);
  app.on("exit", (code) => {
    stopStack();
    process.exit(code ?? 0);
  });
} catch (error) {
  console.error(`[native] ${error instanceof Error ? error.message : error}`);
  stopStack();
  process.exit(1);
}
