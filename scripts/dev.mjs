import { spawn } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, unlinkSync, watch } from "node:fs";
import os from "node:os";
import path from "node:path";
import { buildServer, buildWorker, serverBinary, workerBinary } from "./rust-binaries.mjs";

const root = path.resolve(import.meta.dirname, "..");
const dataDir = path.resolve(root, process.env.DATA_DIR ?? ".data");
// The port is configurable so a second instance can choose a free one:
// PORT=3002 DATA_DIR=.data-test pnpm dev
const apiPort = Number(process.env.PORT ?? 3001);
const restartFile = path.join(dataDir, "restart.request");

/**
 * Load .env for the dev stack.
 *
 * The README has always documented PORT / DATA_DIR / DATABASE_URL in .env, but
 * nothing read the file: values only worked if exported in the shell. Parsing it
 * here gives every child process the same environment, including provider keys
 * like DEEPSEEK_API_KEY.
 */
function loadEnvFile(file) {
  try {
    for (const raw of readFileSync(file, "utf8").split("\n")) {
      const line = raw.trim();
      if (!line || line.startsWith("#")) continue;
      const eq = line.indexOf("=");
      if (eq < 0) continue;
      const key = line.slice(0, eq).trim();
      let value = line.slice(eq + 1).trim();
      if (
        (value.startsWith('"') && value.endsWith('"')) ||
        (value.startsWith("'") && value.endsWith("'"))
      ) {
        value = value.slice(1, -1);
      }
      if (!(key in process.env)) process.env[key] = value;
    }
  } catch {
    /* no .env is normal */
  }
}
loadEnvFile(path.join(root, ".env"));

/**
 * Some Node builds (e.g. hardened app-bundled runtimes) refuse to dlopen
 * ad-hoc-signed native addons such as rollup/esbuild bindings. Prefer a normal
 * user Node for the dev processes; override with AUTOPILOT_NODE.
 */
const nodeCandidates = [
  process.env.AUTOPILOT_NODE,
  path.join(os.homedir(), ".n/bin/node"),
  "/opt/homebrew/bin/node",
  "/usr/local/bin/node",
].filter(Boolean);
let nodeBin = nodeCandidates.find((candidate) => existsSync(candidate)) ?? process.execPath;

const childEnv = {
  ...process.env,
  PATH: `${path.dirname(nodeBin)}:${process.env.PATH ?? ""}`,
};
const children = [];
const COLORS = { api: "\u001b[36m", worker: "\u001b[35m" };
const RESET = "\u001b[0m";
let restarting = false;
let shuttingDown = false;
let watcher = null;
const pendingRestarts = new Set();

function start({ name, command, args, cwd, env }) {
  const child = spawn(command ?? nodeBin, args, {
    cwd,
    env: { ...childEnv, ...env },
    stdio: ["ignore", "pipe", "pipe"],
  });
  const prefix = `${COLORS[name] ?? ""}[${name}]${RESET}`;
  const pipe = (stream, isError) => {
    let buffer = "";
    stream.on("data", (chunk) => {
      buffer += chunk.toString();
      const lines = buffer.split("\n");
      buffer = lines.pop() ?? "";
      for (const line of lines) {
        if (!line.trim()) continue;
        (isError ? process.stderr : process.stdout).write(`${prefix} ${line}\n`);
      }
    });
  };
  pipe(child.stdout, false);
  pipe(child.stderr, true);
  child.on("exit", (code, signal) => {
    const how = signal ? `signal ${signal}` : `code ${code ?? "unknown"}`;
    if (shuttingDown || child.stoppedOnPurpose) return;
    // A crashed service used to leave the UI talking to nothing, with no line in
    // the terminal saying so. Name it, and restart it.
    console.error(`${prefix} stopped unexpectedly (${how})`);
    if (name === "api" || name === "worker") {
      console.error(`${prefix} restarting in 2s — the native app reconnects automatically`);
      const index = children.indexOf(child);
      if (index >= 0) children.splice(index, 1);
      const timer = setTimeout(() => {
        pendingRestarts.delete(timer);
        if (!shuttingDown && !restarting) start({ name, command, args, cwd, env });
      }, 2000);
      pendingRestarts.add(timer);
    }
  });
  children.push(child);
  return child;
}

async function waitForHealth(url, timeoutMs = 45000) {
  const started = Date.now();
  while (Date.now() - started < timeoutMs) {
    try {
      const res = await fetch(url);
      if (res.ok) return true;
    } catch {
      /* not up yet */
    }
    await new Promise((r) => setTimeout(r, 400));
  }
  return false;
}

function stopChild(child) {
  child.stoppedOnPurpose = true;
  if (child.exitCode !== null || child.signalCode !== null) return Promise.resolve();
  return new Promise((resolve) => {
    let settled = false;
    const finish = () => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve();
    };
    const timer = setTimeout(() => {
      try {
        child.kill("SIGKILL");
      } catch {
        /* already gone */
      }
      setTimeout(finish, 5000).unref();
    }, 15000);
    child.once("exit", finish);
    try {
      child.kill("SIGTERM");
    } catch {
      finish();
    }
  });
}

async function stopAll() {
  for (const timer of pendingRestarts) clearTimeout(timer);
  pendingRestarts.clear();
  const current = children.splice(0);
  await Promise.all(current.map(stopChild));
}

const remoteUrl = process.env.AUTOPILOT_REMOTE_URL?.trim().replace(/\/+$/, "") || null;
const workerToken = process.env.AUTOPILOT_WORKER_TOKEN?.trim() || process.env.AUTOPILOT_API_TOKEN?.trim() || null;

/** An optional local worker against a control plane on another machine. */
async function startRemote() {
  const healthy = await waitForHealth(`${remoteUrl}/api/health`, 10000);
  if (!healthy) console.error(`[dev] ${remoteUrl}/api/health did not answer; no worker was started`);
  if (!process.env.AUTOPILOT_API_TOKEN) {
    console.error("[dev] AUTOPILOT_API_TOKEN is not set; a remote control plane will refuse every request");
  }
  if (process.env.AUTOPILOT_REMOTE_WORKER !== "1") {
    console.log();
    console.log("  Autopilot (remote control plane)");
    console.log("  ---------------------");
    console.log(`  api        ${remoteUrl}`);
    console.log("  nothing to start locally; run `pnpm native` to attach the native app.");
    console.log("");
    return false;
  }
  if (!buildWorker()) {
    console.error("[dev] the worker did not build; see cargo's output above");
    return false;
  }
  start({
    name: "worker",
    command: workerBinary,
    args: [],
    cwd: root,
    env: {
      CONTROL_URL: `${remoteUrl.replace(/^http/, "ws")}/api/worker`,
      RUNTIME_ID: process.env.RUNTIME_ID ?? `rt_${os.hostname().split(".")[0].replace(/[^A-Za-z0-9_-]/g, "-")}`,
      ...(workerToken && !process.env.RUNTIME_TOKEN ? { RUNTIME_TOKEN: workerToken } : {}),
    },
  });
  console.log();
  console.log("  Autopilot (remote control plane)");
  console.log("  ---------------------");
  console.log("  worker     this machine, in git transport mode");
  console.log(`  api        ${remoteUrl}`);
  console.log("");
  return true;
}

async function startAll() {
  if (remoteUrl) return startRemote();
  // The control plane is the Rust server (apps/server), which runs the
  // TypeScript API behind it for the routes not ported yet.
  // AUTOPILOT_API=typescript runs the TypeScript API alone, as before.
  const typescriptOnly = process.env.AUTOPILOT_API?.trim() === "typescript";
  if (!typescriptOnly && !buildServer()) {
    console.error("[dev] the server did not build; see cargo's output above");
    return false;
  }
  start({
    name: "api",
    ...(typescriptOnly
      ? { args: [path.join(root, "node_modules/tsx/dist/cli.mjs"), "apps/api/src/server.ts"] }
      : { command: serverBinary, args: [] }),
    cwd: root,
    env: { DATA_DIR: dataDir, PORT: String(apiPort) },
  });

  // The first start over a WebAssembly database copies it to the native
  // engine before the server answers, so allow it more time than a boot.
  const healthy = await waitForHealth(`http://127.0.0.1:${apiPort}/api/health`, typescriptOnly ? 45000 : 300000);
  if (!healthy) {
    console.error(
      "[dev] the API did not become healthy in time — it may have crashed during boot. See the [api] lines above for the error.",
    );
    return false;
  }

  if (!buildWorker()) {
    console.error("[dev] the worker did not build; see cargo's output above");
    return false;
  }
  start({
    name: "worker",
    command: workerBinary,
    args: [],
    cwd: root,
    env: {
      CONTROL_URL: `ws://127.0.0.1:${apiPort}/api/worker`,
      ...(workerToken && !process.env.RUNTIME_TOKEN ? { RUNTIME_TOKEN: workerToken } : {}),
    },
  });

  console.log(`[dev] node: ${nodeBin}`);
  console.log();
  console.log("  Autopilot");
  console.log("  ---------------------");
  console.log(`  api        http://127.0.0.1:${apiPort}`);
  console.log("  client     pnpm native (attach to this stack)");
  console.log("");
  return true;
}

const shutdown = () => {
  shuttingDown = true;
  watcher?.close();
  watcher = null;
  void stopAll().then(() => process.exit(0));
};
process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);
process.on("SIGHUP", shutdown);

// When the desktop shell or terminal that started us dies without signalling,
// we are re-parented; stay and we keep a second API on the data directory.
const parentPid = process.ppid;
setInterval(() => {
  if (!shuttingDown && process.ppid !== parentPid) {
    console.error("[dev] parent process exited; stopping api and worker");
    shutdown();
  }
}, 2000).unref();

async function checkRestartRequest() {
  if (restarting || !existsSync(restartFile)) return;
  restarting = true;
  try {
    unlinkSync(restartFile);
  } catch {
    /* another event won the race */
  }

  console.log("[dev] update requested; restarting api and worker");
  await stopAll();
  const ready = await startAll();
  restarting = false;
  if (!ready) shutdown();
}

mkdirSync(dataDir, { recursive: true });
// A request left over from before this supervisor started has already been
// applied by whoever wrote it; drop it instead of restarting the fresh boot.
if (existsSync(restartFile)) {
  try {
    unlinkSync(restartFile);
  } catch {
    /* ignore */
  }
}

const ready = await startAll();
if (ready) {
  watcher = watch(dataDir, (_event, filename) => {
    if (String(filename) === "restart.request") void checkRestartRequest();
  });
} else {
  shutdown();
}
