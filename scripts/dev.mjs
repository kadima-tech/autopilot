import { spawn } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");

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
const COLORS = { api: "\u001b[36m", worker: "\u001b[35m", web: "\u001b[32m" };
const RESET = "\u001b[0m";

function start({ name, args, cwd, env }) {
  const child = spawn(nodeBin, args, {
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
    if (code !== 0 && code !== null) console.error(`${prefix} exited with ${code} ${signal ?? ""}`);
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

const shutdown = () => {
  for (const child of children) child.kill("SIGTERM");
  setTimeout(() => process.exit(0), 300);
};
process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);

start({
  name: "api",
  args: [path.join(root, "node_modules/tsx/dist/cli.mjs"), "apps/api/src/server.ts"],
  cwd: root,
  env: { DATA_DIR: path.join(root, ".data") },
});

const healthy = await waitForHealth("http://127.0.0.1:3001/api/health");
if (!healthy) {
  console.error("[dev] API did not become healthy; aborting");
  shutdown();
}

start({
  name: "worker",
  args: [path.join(root, "node_modules/tsx/dist/cli.mjs"), "workers/runtime-agent/src/index.ts"],
  cwd: root,
  env: { CONTROL_URL: "ws://127.0.0.1:3001/api/worker" },
});

start({
  name: "web",
  args: [
    path.join(root, "apps/web/node_modules/vite/bin/vite.js"),
    "--port",
    "5180",
    "--strictPort",
    "--host",
    "127.0.0.1",
  ],
  cwd: path.join(root, "apps/web"),
  env: {},
});

console.log(`[dev] node: ${nodeBin}`);
console.log();
console.log("  Autopilot");
console.log("  ---------------------");
console.log("  workbench  http://127.0.0.1:5180");
console.log("  api        http://127.0.0.1:3001");
console.log("");
