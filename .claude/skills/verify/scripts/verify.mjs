#!/usr/bin/env node
// Drives a disposable Autopilot instance for verification: a private control plane
// (and optionally a worker) plus the native app, each with its own data, state and port.
//
//   verify.mjs up <name> [--port N] [--worker]     foreground; run it in the background
//   verify.mjs doctor <name>                       read-only: is this instance worth driving?
//   verify.mjs api <name> <METHOD> <path> [json]   one HTTP call, body printed, exit 1 on >= 400
//   verify.mjs command <name> <type> [payload]     POST /api/commands, result printed
//   verify.mjs shot <name> <file.png> [app flags]  one native capture, then the app exits
//   verify.mjs drive <name> <steps.jsonl>          a scripted native session (see SKILL.md)
//   verify.mjs down <name>                         stop what `up` started, delete its data
//
// Instance state lives in .data-verify/<name>/; evidence in .data-verify-evidence/<name>/,
// which `down` never touches. Both match .gitignore's `.data-*/`.
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, rmSync, writeFileSync, readdirSync } from "node:fs";
import path from "node:path";

const root = execFileSync("git", ["rev-parse", "--show-toplevel"], { cwd: import.meta.dirname, encoding: "utf8" }).trim();
const targetDir = process.env.CARGO_TARGET_DIR || path.join(root, "target");
const [, , verb, name, ...rest] = process.argv;

function die(message) {
  console.error(`verify: ${message}`);
  process.exit(1);
}

if (!verb || verb === "-h" || verb === "--help") {
  console.log(readFileSync(new URL(import.meta.url), "utf8").split("\n").slice(1, 12).map((l) => l.replace(/^\/\/ ?/, "")).join("\n"));
  process.exit(0);
}
if (!name || !/^[a-z0-9][a-z0-9-]{0,30}$/.test(name)) die("give an instance name: lowercase letters, digits and dashes");

const instance = path.join(root, ".data-verify", name);
const evidence = path.join(root, ".data-verify-evidence", name);
const metaFile = path.join(instance, "instance.json");
const meta = () => (existsSync(metaFile) ? JSON.parse(readFileSync(metaFile, "utf8")) : null);
const head = () => execFileSync("git", ["rev-parse", "HEAD"], { cwd: root, encoding: "utf8" }).trim();
const alive = (pid) => {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
};

function requireInstance() {
  const m = meta();
  if (!m) die(`no instance "${name}" (start it with: verify.mjs up ${name})`);
  if (!alive(m.pid)) die(`instance "${name}" is not running (pid ${m.pid} is gone); run verify.mjs down ${name}, then up again`);
  return m;
}

async function call(m, method, route, body) {
  const response = await fetch(`${m.api}${route}`, {
    method,
    headers: body === undefined ? {} : { "content-type": "application/json" },
    body: body === undefined ? undefined : JSON.stringify(body),
  });
  const text = await response.text();
  let json = null;
  try {
    json = JSON.parse(text);
  } catch {
    /* not JSON */
  }
  return { status: response.status, json, text };
}

function cargoBuild(packages) {
  const args = ["build", ...packages.flatMap((p) => ["-p", p])];
  const result = spawnSync("cargo", args, { cwd: root, stdio: ["ignore", "inherit", "inherit"] });
  if (result.status !== 0) die(`cargo ${args.join(" ")} failed`);
}

const bin = (crate) => path.join(targetDir, "debug", crate);

async function waitFor(check, timeoutMs, what) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      if (await check()) return;
    } catch {
      /* not yet */
    }
    await new Promise((r) => setTimeout(r, 500));
  }
  throw new Error(`${what} did not happen within ${timeoutMs / 1000}s`);
}

async function up() {
  const portArg = rest.indexOf("--port");
  const port = portArg >= 0 ? Number(rest[portArg + 1]) : 3055;
  const withWorker = rest.includes("--worker");
  const old = meta();
  if (old && alive(old.pid)) die(`instance "${name}" is already running (pid ${old.pid}, ${old.api}); drive it or run down first`);
  const busy = spawnSync("lsof", ["-nP", `-iTCP:${port}`, "-sTCP:LISTEN", "-t"], { encoding: "utf8" }).stdout.trim();
  if (busy) die(`port ${port} is already in use (pid ${busy}); pick another with --port`);

  rmSync(instance, { recursive: true, force: true });
  mkdirSync(instance, { recursive: true });
  const dataDir = path.join(instance, "data");
  const api = `http://127.0.0.1:${port}`;

  // The worker would otherwise follow main (git pull/reset of this checkout), share this
  // machine's runtime id and keychain identity, and read the repo's .env.
  const env = {
    ...process.env,
    PORT: String(port),
    DATA_DIR: dataDir,
    RUNTIME_ID: `rt_verify_${name.replace(/-/g, "_")}`,
    AUTOPILOT_WORKER_AUTO_UPDATE: "0",
    AUTOPILOT_RUNTIME_KEY_DIR: path.join(instance, "runtime-identity"),
    AUTOPILOT_RUNTIME_KEY_STORE: "file",
  };
  delete env.AUTOPILOT_API_TOKEN;
  delete env.AUTOPILOT_API_URL;
  delete env.AUTOPILOT_REMOTE_URL;

  let child;
  if (withWorker) {
    // dev.mjs builds the server and worker itself and stops if its parent exits: this process stays as that parent.
    child = spawn(process.execPath, [path.join(root, "scripts/dev.mjs")], { cwd: root, env, stdio: "inherit", detached: true });
  } else {
    cargoBuild(["autopilot-server"]);
    child = spawn(bin("autopilot-server"), [], { cwd: root, env, stdio: "inherit", detached: true });
  }
  const record = { name, pid: process.pid, child: child.pid, api, port, dataDir, worker: withWorker, commit: head(), started: new Date().toISOString() };
  writeFileSync(metaFile, JSON.stringify(record, null, 2));

  const stop = (signal) => {
    try {
      process.kill(-child.pid, "SIGTERM");
    } catch {
      /* gone */
    }
    setTimeout(() => process.exit(signal ? 0 : 1), 3000).unref();
  };
  process.on("SIGTERM", () => stop(true));
  process.on("SIGINT", () => stop(true));
  child.on("exit", (code) => {
    console.error(`verify: the ${withWorker ? "stack" : "server"} exited (${code})`);
    process.exit(code ?? 1);
  });

  try {
    // Usable, not just listening: the first boot seeds a project, and the snapshot must show it.
    await waitFor(async () => (await call(record, "GET", "/api/health")).status === 200, 300_000, "the API answering /api/health");
    await waitFor(async () => {
      const projects = (await call(record, "GET", "/api/projects")).json;
      const list = Array.isArray(projects) ? projects : projects?.projects;
      return Array.isArray(list) && list.length > 0;
    }, 60_000, "the seeded project appearing in /api/projects");
    if (withWorker) {
      await waitFor(async () => {
        const runtimes = (await call(record, "GET", "/api/runtimes")).json;
        const list = Array.isArray(runtimes) ? runtimes : runtimes?.runtimes ?? [];
        return list.some((r) => r.id === env.RUNTIME_ID && r.status === "online");
      }, 600_000, `the worker ${env.RUNTIME_ID} coming online`);
    }
  } catch (error) {
    console.error(`verify: ${error.message}`);
    stop(false);
    return;
  }
  console.log(`verify: ready ${api} (instance ${name}, data ${dataDir})`);
}

async function doctor() {
  const m = requireInstance();
  const problems = [];
  const owner = spawnSync("lsof", ["-nP", `-iTCP:${m.port}`, "-sTCP:LISTEN", "-Fp"], { encoding: "utf8" }).stdout;
  const listeners = [...owner.matchAll(/^p(\d+)/gm)].map((x) => Number(x[1]));
  const ours = new Set([m.pid, m.child]);
  const descendants = spawnSync("pgrep", ["-g", String(m.child)], { encoding: "utf8" }).stdout.split("\n").filter(Boolean).map(Number);
  descendants.forEach((pid) => ours.add(pid));
  if (!listeners.length) problems.push(`nothing listens on port ${m.port}`);
  else if (!listeners.some((pid) => ours.has(pid))) problems.push(`port ${m.port} belongs to pid ${listeners.join(",")}, not to this instance`);
  const health = await call(m, "GET", "/api/health").catch((e) => ({ status: 0, text: e.message }));
  if (health.status !== 200) problems.push(`/api/health answered ${health.status} ${health.text.slice(0, 120)}`);
  if (m.commit !== head()) problems.push(`started at ${m.commit.slice(0, 8)} but HEAD is ${head().slice(0, 8)}: restart to drive the current code`);
  const projects = (await call(m, "GET", "/api/projects").catch(() => ({ json: null }))).json;
  const list = Array.isArray(projects) ? projects : projects?.projects ?? [];
  if (m.worker) {
    const runtimes = (await call(m, "GET", "/api/runtimes").catch(() => ({ json: null }))).json;
    const rlist = Array.isArray(runtimes) ? runtimes : runtimes?.runtimes ?? [];
    const self = rlist.find((r) => r.id === `rt_verify_${name.replace(/-/g, "_")}`);
    if (self?.status !== "online") problems.push(`the instance's worker is ${self?.status ?? "not registered"}`);
  }
  console.log(JSON.stringify({ instance: name, api: m.api, pid: m.pid, worker: m.worker, commit: m.commit.slice(0, 8), dataDir: m.dataDir, projects: list.map((p) => `${p.id} ${p.name}`), evidence }, null, 2));
  if (problems.length) {
    problems.forEach((p) => console.error(`doctor: ${p}`));
    process.exit(1);
  }
  console.log("doctor: ok");
}

async function apiVerb() {
  const m = requireInstance();
  const [method, route, body] = rest;
  if (!method || !route) die("usage: api <name> <METHOD> <path> [json]");
  const answer = await call(m, method.toUpperCase(), route, body === undefined ? undefined : JSON.parse(body));
  console.log(answer.json ? JSON.stringify(answer.json, null, 2) : answer.text);
  if (answer.status >= 400) die(`${method} ${route} answered ${answer.status}`);
}

async function commandVerb() {
  const m = requireInstance();
  const [type, payload] = rest;
  if (!type) die("usage: command <name> <type> [payload-json]");
  const answer = await call(m, "POST", "/api/commands", { type, payload: payload ? JSON.parse(payload) : {} });
  console.log(answer.json ? JSON.stringify(answer.json, null, 2) : answer.text);
  if (answer.status >= 400 || answer.json?.ok === false) die(`${type} answered ${answer.status}`);
}

function nativeBinary() {
  cargoBuild(["autopilot-engineering"]);
  return bin("autopilot-engineering");
}

/** The app with its own state file and support dir, so the user's own window state, caches and plugins stay out. */
function nativeEnv(m, extra = {}) {
  const env = { ...process.env, AUTOPILOT_NATIVE_SUPPORT_DIR: path.join(instance, "native-support"), ...extra };
  delete env.AUTOPILOT_API_TOKEN;
  delete env.AUTOPILOT_API_URL;
  return env;
}
const nativeArgs = (m) => ["--api", m.api, "--state", path.join(instance, "native-state.json")];

function evidencePath(file) {
  mkdirSync(evidence, { recursive: true });
  return path.isAbsolute(file) ? file : path.join(evidence, file);
}

function shot() {
  const m = requireInstance();
  const [file, ...flags] = rest;
  if (!file) die("usage: shot <name> <file.png> [--screen VIEW] [--workstream ID] [--open-new-task] …");
  const out = evidencePath(file);
  const binary = nativeBinary();
  const delay = flags.includes("--capture-delay-ms") ? [] : ["--capture-delay-ms", "4000"];
  const result = spawnSync(binary, [...nativeArgs(m), ...flags, "--capture", out, ...delay, "--exit-after-capture", "--capture-hidden"], {
    cwd: root,
    env: nativeEnv(m),
    encoding: "utf8",
    timeout: 120_000,
  });
  const notes = (result.stderr ?? "").split("\n").filter((l) => l.startsWith("capture note:"));
  notes.forEach((l) => console.error(l));
  if (result.status !== 0 || !existsSync(out)) {
    console.error((result.stderr ?? "").split("\n").slice(-15).join("\n"));
    die(`capture failed (exit ${result.status ?? result.signal})`);
  }
  console.log(out);
}

// steps.jsonl: one JSON object per line.
//   {"wait": 1500}                         sleep
//   {"show": "planning"} / {"show": "engineering", "workstream": "ws_…"}
//   {"keys": "cmd-shift-m"}                GPUI keystrokes
//   {"text": "hello"}                      typed text
//   {"click": [x, y]} / {"scroll": [x, y, dy]} / {"drag": [x, y, toX, toY]}   window points; last resort
//   {"capture": "name.png"}                PNG into the evidence directory
//   {"api": ["GET", "/api/note-captures"], "save": "captures.json"}   read state mid-session
async function drive() {
  const m = requireInstance();
  const [stepsFile, ...flags] = rest;
  if (!stepsFile) die("usage: drive <name> <steps.jsonl> [app flags]");
  const steps = readFileSync(stepsFile, "utf8").split("\n").filter((l) => l.trim() && !l.trim().startsWith("#")).map((l) => JSON.parse(l));
  const binary = nativeBinary();
  mkdirSync(evidence, { recursive: true });
  const app = spawn(binary, [...nativeArgs(m), "--control", ...flags], {
    cwd: root,
    env: nativeEnv(m, { AUTOPILOT_NATIVE_TEST_INPUT: "1" }),
    stdio: ["pipe", "pipe", "pipe"],
  });
  const transcript = [];
  const log = (line) => {
    transcript.push(`${new Date().toISOString()} ${line}`);
    console.log(line);
  };
  let ready = null;
  const readyPromise = new Promise((resolve) => (ready = resolve));
  let buffer = "";
  app.stdout.on("data", (chunk) => {
    buffer += chunk;
    const lines = buffer.split("\n");
    buffer = lines.pop();
    for (const line of lines) if (line.startsWith("@autopilot ")) {
      log(`< ${line}`);
      if (line.includes('"type":"ready"')) ready();
    }
  });
  const stderrTail = [];
  app.stderr.on("data", (chunk) => {
    for (const line of String(chunk).split("\n")) if (line.trim()) {
      stderrTail.push(line);
      if (stderrTail.length > 40) stderrTail.shift();
    }
  });
  const exited = new Promise((resolve) => app.on("exit", resolve));
  const send = (message) => {
    const line = `@autopilot ${JSON.stringify(message)}`;
    log(`> ${line}`);
    app.stdin.write(`${line}\n`);
  };
  const timeout = setTimeout(() => {
    console.error(stderrTail.join("\n"));
    app.kill("SIGKILL");
    die("the app sent no ready line within 120s");
  }, 120_000);
  const first = await Promise.race([readyPromise.then(() => "ready"), exited.then((code) => ({ code }))]);
  clearTimeout(timeout);
  if (first !== "ready") die(`the app exited (${first.code}) before ready:\n${stderrTail.join("\n")}`);

  let failed = null;
  for (const step of steps) {
    if (step.wait) await new Promise((r) => setTimeout(r, step.wait));
    else if (step.show) send({ type: "show", route: { screen: step.show, ...(step.workstream ? { workstreamId: step.workstream } : {}) } });
    else if (step.keys) send({ type: "test-input", input: { kind: "keys", keys: step.keys } });
    else if (step.text !== undefined) send({ type: "test-input", input: { kind: "text", text: step.text } });
    else if (step.click) send({ type: "test-input", input: { kind: "click", x: step.click[0], y: step.click[1] } });
    else if (step.scroll) send({ type: "test-input", input: { kind: "scroll", x: step.scroll[0], y: step.scroll[1], dy: step.scroll[2] } });
    else if (step.drag) send({ type: "test-input", input: { kind: "drag", x: step.drag[0], y: step.drag[1], to_x: step.drag[2], to_y: step.drag[3] } });
    else if (step.capture) {
      const out = evidencePath(step.capture);
      rmSync(out, { force: true });
      send({ type: "capture", path: out });
      try {
        await waitFor(async () => existsSync(out), 15_000, `capture ${step.capture}`);
        log(`= captured ${out}`);
      } catch (error) {
        failed = `${error.message}: ${stderrTail.filter((l) => /capture|blank/i.test(l)).slice(-3).join(" | ")}`;
        break;
      }
    } else if (step.api) {
      const [method, route, body] = step.api;
      const answer = await call(m, method, route, body);
      log(`= ${method} ${route} -> ${answer.status}`);
      if (step.save) writeFileSync(evidencePath(step.save), answer.json ? JSON.stringify(answer.json, null, 2) : answer.text);
    } else {
      failed = `unknown step ${JSON.stringify(step)}`;
      break;
    }
  }
  send({ type: "quit" });
  app.stdin.end();
  await Promise.race([exited, new Promise((r) => setTimeout(r, 5000))]);
  if (app.exitCode === null) app.kill("SIGTERM");
  const transcriptFile = evidencePath(`${path.basename(stepsFile).replace(/\.[^.]+$/, "")}.transcript.txt`);
  writeFileSync(transcriptFile, `${transcript.join("\n")}\n\n# app stderr (last 40 lines)\n${stderrTail.join("\n")}\n`);
  console.log(`transcript ${transcriptFile}`);
  if (failed) die(failed);
}

async function down() {
  const m = meta();
  if (m && alive(m.pid)) {
    process.kill(m.pid, "SIGTERM");
    await waitFor(async () => !alive(m.pid), 30_000, `instance pid ${m.pid} exiting`).catch(() => {
      // Only what this instance started: its supervisor and the child's process group.
      try {
        process.kill(-m.child, "SIGKILL");
      } catch {
        /* gone */
      }
      try {
        process.kill(m.pid, "SIGKILL");
      } catch {
        /* gone */
      }
    });
  }
  if (m) {
    try {
      process.kill(-m.child, 0);
      process.kill(-m.child, "SIGKILL");
    } catch {
      /* group already gone */
    }
  }
  rmSync(instance, { recursive: true, force: true });
  const kept = existsSync(evidence) ? readdirSync(evidence) : [];
  console.log(`verify: instance ${name} stopped and its data removed; evidence kept in ${evidence} (${kept.length} files)`);
}

const verbs = { up, doctor, api: apiVerb, command: commandVerb, shot, drive, down };
if (!verbs[verb]) die(`unknown verb ${verb}`);
await verbs[verb]();
