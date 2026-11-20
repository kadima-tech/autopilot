#!/usr/bin/env node
// An isolated local stack for screenshots and checks: its own port, its own
// data folder under .data-preview/, demo accounts, and nothing from a remote
// control plane.
//
//   pnpm preview [--name NAME] [--port N] [--keep]
//
// It prints a ready line with the API URL and the capture command, then runs
// until stopped (Ctrl-C, or killing it). Agents run it in the background and
// wait for the ready line. Every start is fresh unless --keep is given.
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, openSync, rmSync } from "node:fs";
import net from "node:net";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");
const READY_TIMEOUT_MS = 20 * 60_000;
const PROGRESS_MS = 15_000;

function usage(message) {
  if (message) console.error(`[preview] ${message}`);
  console.error("usage: pnpm preview [--name NAME] [--port N] [--keep]");
  process.exit(2);
}

const args = process.argv.slice(2).filter((arg) => arg !== "--");
let name = "preview";
let port = null;
let keep = false;
for (let i = 0; i < args.length; i += 1) {
  const arg = args[i];
  if (arg === "--name") name = args[++i] ?? usage("--name needs a value");
  else if (arg === "--port") port = Number(args[++i] ?? usage("--port needs a value"));
  else if (arg === "--keep") keep = true;
  else if (arg === "-h" || arg === "--help") usage();
  else usage(`unknown argument ${arg}`);
}
if (!/^[A-Za-z0-9_-]{1,40}$/.test(name)) usage(`bad name ${name}`);

/** A port nothing listens on right now. */
function freePort() {
  return new Promise((resolve, reject) => {
    const server = net.createServer();
    server.once("error", reject);
    server.listen(0, "127.0.0.1", () => {
      const { port: found } = server.address();
      server.close(() => resolve(found));
    });
  });
}

async function healthy(origin) {
  try {
    return (await fetch(`${origin}/api/health`, { signal: AbortSignal.timeout(1500) })).ok;
  } catch {
    return false;
  }
}

port ??= await freePort();
const api = `http://127.0.0.1:${port}`;
const dataDir = path.join(root, ".data-preview", name);
if (!keep && existsSync(dataDir)) rmSync(dataDir, { recursive: true, force: true });
mkdirSync(dataDir, { recursive: true });
const logFile = path.join(dataDir, "stack.log");

// The stack's whole configuration is set here. Values are set (empty where
// "none" is meant) rather than removed, because dev.mjs fills unset values
// from the checkout's .env, which may point at a remote control plane.
const env = {
  ...process.env,
  PORT: String(port),
  // Loopback only: the preview has no API token.
  AUTOPILOT_HOST: "127.0.0.1",
  DATA_DIR: dataDir,
  DATABASE_URL: "",
  AUTOPILOT_API_URL: "",
  AUTOPILOT_API_TOKEN: "",
  AUTOPILOT_WORKER_TOKEN: "",
  AUTOPILOT_REMOTE_URL: "",
  AUTOPILOT_REMOTE_WORKER: "0",
  RUNTIME_ID: "rt_local",
  RUNTIME_TOKEN: "",
  CONTROL_URL: "",
  // The preview's runtime key lives in its folder: no keychain prompt, and the
  // computer's own runtime identity is never touched.
  AUTOPILOT_RUNTIME_KEY_STORE: "file",
  AUTOPILOT_RUNTIME_KEY_DIR: path.join(dataDir, "runtime-keys"),
  AUTOPILOT_WORKSPACE_ENCRYPTION: "off",
  AUTOPILOT_DEMO_ACCOUNTS: "1",
  // Per-command git config a run carries is for its own checkout, not the stack's.
  GIT_CONFIG_PARAMETERS: "",
  GIT_CONFIG_COUNT: "0",
};

const log = openSync(logFile, "a");
const stack = spawn(process.execPath, [path.join(root, "scripts/dev.mjs")], {
  cwd: root,
  env,
  stdio: ["ignore", log, log],
  detached: true,
});

function stop() {
  if (stack.exitCode !== null) return;
  try {
    process.kill(-stack.pid, "SIGTERM");
  } catch {
    stack.kill("SIGTERM");
  }
}
for (const signal of ["SIGINT", "SIGTERM", "SIGHUP"]) {
  process.on(signal, () => {
    stop();
    process.exit(0);
  });
}
process.on("exit", stop);
stack.on("exit", (code) => {
  console.error(`[preview] the stack exited (${code ?? "signal"}); see ${logFile}`);
  process.exit(1);
});

/** The preview's own runtime, once it has registered. */
async function runtime() {
  try {
    const response = await fetch(`${api}/api/runtimes`, { signal: AbortSignal.timeout(3000) });
    const body = await response.json();
    const list = Array.isArray(body) ? body : (body.runtimes ?? []);
    return list.find((entry) => entry.id === env.RUNTIME_ID) ?? null;
  } catch {
    return null;
  }
}

console.log(`[preview] starting an isolated stack on ${api} (data ${path.relative(root, dataDir)}, log ${path.relative(root, logFile)})`);
const started = Date.now();
let lastNote = started;
let stage = "the API";
// Ready means the API answers and its worker is online and approved: a fresh
// preview's device key is new, and nobody is there to approve it.
for (;;) {
  if (stage === "the API" && (await healthy(api))) stage = "its worker";
  if (stage === "its worker") {
    const own = await runtime();
    if (own?.status === "online" && own.approvalState === "approved") break;
    if (own?.status === "online" && own.approvalState === "pending") {
      await fetch(`${api}/api/runtimes/${env.RUNTIME_ID}/approve`, { method: "POST" }).catch(() => undefined);
    }
  }
  if (Date.now() - started > READY_TIMEOUT_MS) {
    console.error(`[preview] ${stage} was not ready after ${READY_TIMEOUT_MS / 60_000} minutes; see ${logFile}`);
    stop();
    process.exit(1);
  }
  if (Date.now() - lastNote >= PROGRESS_MS) {
    lastNote = Date.now();
    console.log(`[preview] waiting for ${stage} (${Math.round((Date.now() - started) / 1000)}s; a first start builds with cargo)…`);
  }
  await new Promise((resolve) => setTimeout(resolve, 1000));
}

console.log(`[preview] ready: ${api}`);
console.log(`[preview] seeded: project proj_notes (Notes API), one demo account per harness`);
console.log(`[preview] commands: curl -s ${api}/api/... ; POST ${api}/api/commands`);
console.log(
  `[preview] capture: AUTOPILOT_API_URL=${api} pnpm native -- --capture /abs/shot.png --capture-delay-ms 4000 ` +
    `--exit-after-capture --capture-hidden [--screen VIEW | --workstream ws_… | --task ptask_…]`,
);
// Keep running until stopped.
await new Promise(() => {});
