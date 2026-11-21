// Start the native app: attach to a running local API (or start the stack with
// scripts/dev.mjs), build the GPUI binary, and run it against that API.
// On macOS the binary runs from a development app bundle, because
// notifications are only delivered to a process with a bundle identifier.
// The bundle is signed ad hoc, so every rebuild is a new app to macOS: it
// asks again for the microphone and speech recognition (voice mode). When
// the checkout is on another filesystem from the app's support directory, the
// launcher runs a copy of the bundle from that directory instead, so an
// external development volume dropping out cannot freeze the running app.
// Nothing here touches the Tauri shell.
//
// Installed plugins approved on this computer are built into the app
// (scripts/plugins.mjs). The app asks for a rebuild by exiting with
// RELAUNCH_EXIT_CODE, after "Install on this computer" in Settings → Plugins.
//
//   pnpm native [-- --screen projects --workstream ws_…]
//   pnpm native --release
//   AUTOPILOT_API_URL=https://autopilot.example AUTOPILOT_API_TOKEN=… pnpm native
//
// Against a remote API with AUTOPILOT_REMOTE_URL and AUTOPILOT_REMOTE_WORKER=1
// set, this Mac's worker is started too (scripts/dev.mjs in remote mode), so
// its harnesses are available while the app runs.
import { execFileSync, spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { appExecutable, localAppBundle, stageAppBundle } from "./app-bundle.mjs";
import { PLUGIN_BUILD_BINARY, supportDir, syncPlugins } from "./plugins.mjs";
import { workerBinary } from "./rust-binaries.mjs";

const root = path.resolve(import.meta.dirname, "..");
const manifest = path.join(root, "Cargo.toml");
const apiPort = Number(process.env.PORT ?? 3001);
const STARTUP_TIMEOUT_MS = 60_000;

const args = process.argv.slice(2).filter((arg) => arg !== "--");
const release = args.includes("--release");
const passthrough = args.filter((arg) => arg !== "--release");
const remote = process.env.AUTOPILOT_API_URL;
const api = remote ?? `http://127.0.0.1:${apiPort}`;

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
  // The supervisor runs in its own process group so one signal stops api and worker.
  try {
    process.kill(-stack.pid, "SIGTERM");
  } catch {
    stack.kill("SIGTERM");
  }
}

/** The binary scripts/dev.mjs starts as this checkout's worker. */
const workerCommand = workerBinary;

function localWorkerRunning() {
  try {
    return execFileSync("ps", ["-axo", "command="], { encoding: "utf8" }).split("\n").some((line) => line.includes(workerCommand));
  } catch {
    return false;
  }
}

function startStack() {
  stack = spawn(process.execPath, [path.join(root, "scripts/dev.mjs")], {
    cwd: root,
    env: process.env,
    stdio: "inherit",
    detached: true,
  });
}

async function ensureStack() {
  if (remote) {
    if (process.env.AUTOPILOT_REMOTE_WORKER !== "1" || !process.env.AUTOPILOT_REMOTE_URL) return;
    if (localWorkerRunning()) {
      console.log("[native] this Mac's worker is already running");
      return;
    }
    console.log(`[native] starting this Mac's worker against ${process.env.AUTOPILOT_REMOTE_URL}…`);
    startStack();
    return;
  }
  if (await healthy(api)) {
    console.log(`[native] attached to the running API (${api})`);
    return;
  }
  console.log("[native] starting the local stack (scripts/dev.mjs)…");
  startStack();
  const deadline = Date.now() + STARTUP_TIMEOUT_MS;
  while (Date.now() < deadline) {
    if (stack.exitCode !== null) throw new Error(`the stack exited with code ${stack.exitCode}`);
    if (await healthy(api)) return;
    await new Promise((resolve) => setTimeout(resolve, 500));
  }
  throw new Error(`the stack did not become healthy within ${STARTUP_TIMEOUT_MS / 1000}s`);
}

const targetDir = path.join(root, "target");
/** The app's exit code that asks for a rebuild and a restart. Mirrors `local_plugins::RELAUNCH_EXIT_CODE`. */
const RELAUNCH_EXIT_CODE = 75;

/** Build the plain app, or the generated crate at `pluginBuild` that adds this computer's plugins. */
function build(pluginBuild = null) {
  const cargo = pluginBuild
    ? ["build", "--manifest-path", pluginBuild]
    : ["build", "--manifest-path", manifest, "-p", "autopilot-engineering"];
  if (release) cargo.push("--release");
  // One target directory for both, so the plugin build reuses everything the app's own build compiled.
  const result = spawnSync("cargo", cargo, { cwd: root, stdio: "inherit", env: { ...process.env, CARGO_TARGET_DIR: targetDir } });
  if (result.status !== 0) throw new Error("cargo build failed");
  const binary = path.join(targetDir, release ? "release" : "debug", pluginBuild ? PLUGIN_BUILD_BINARY : "autopilot-engineering");
  return process.platform === "darwin" ? bundle(binary) : binary;
}

/** Build the app with the plugins approved on this computer; without them if that cannot be done. */
async function buildWithPlugins() {
  let pluginBuild = null;
  try {
    const log = (message) => console.log(`[native] ${message}`);
    pluginBuild = (await syncPlugins({ api, token: process.env.AUTOPILOT_API_TOKEN, log })).manifest;
  } catch (error) {
    console.error(`[native] could not check for plugins: ${error instanceof Error ? error.message : error}`);
  }
  if (pluginBuild) {
    try {
      return build(pluginBuild);
    } catch {
      console.error("[native] the build with plugins failed; starting the app without them");
    }
  }
  return build();
}

const INFO_PLIST = `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>tech.kadima.autopilot.native</string>
  <key>CFBundleName</key><string>Autopilot</string>
  <key>CFBundleDisplayName</key><string>Autopilot</string>
  <key>CFBundleExecutable</key><string>autopilot-engineering</string>
  <key>CFBundleIconFile</key><string>icon</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.1.0</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSMicrophoneUsageDescription</key><string>Autopilot listens for "Hey Autopilot" and your spoken commands only while voice mode is on.</string>
  <key>NSSpeechRecognitionUsageDescription</key><string>Autopilot turns your spoken commands into text with Apple's speech recogniser, running on this Mac only.</string>
</dict>
</plist>
`;

/** Wrap the binary in target/<profile>/Autopilot.app and launch the copy on the internal disk when needed. */
function bundle(binary) {
  const app = path.join(path.dirname(binary), "Autopilot.app");
  const resources = path.join(app, "Contents/Resources");
  fs.mkdirSync(path.dirname(appExecutable(app)), { recursive: true });
  fs.mkdirSync(resources, { recursive: true });
  fs.writeFileSync(path.join(app, "Contents/Info.plist"), INFO_PLIST);
  fs.copyFileSync(path.join(root, "apps/native/engineering/assets/icon.icns"), path.join(resources, "icon.icns"));
  fs.copyFileSync(binary, appExecutable(app));
  const signed = spawnSync("codesign", ["--force", "--sign", "-", app], { stdio: "inherit" });
  if (signed.status !== 0) throw new Error("could not sign the development bundle");

  // The app's state is already on the internal disk; keep its executable there
  // too when the build is on an external volume whose disappearance used to
  // freeze the running process.
  const staged = stageAppBundle(app, localAppBundle(supportDir()), {
    log: (message) => console.log(`[native] ${message}`),
  });
  if (!staged.staged) return staged.executable;
  const verified = spawnSync("codesign", ["--verify", staged.bundle], { stdio: ["ignore", "ignore", "pipe"] });
  if (verified.status !== 0) {
    const detail = verified.stderr?.toString().trim();
    console.error(`[native] the staged app's signature did not survive the copy${detail ? `: ${detail}` : ""}; signing it again`);
    const resigned = spawnSync("codesign", ["--force", "--sign", "-", staged.bundle], { stdio: "inherit" });
    if (resigned.status !== 0) {
      console.error("[native] could not sign the staged app; running the build from its own volume");
      return appExecutable(app);
    }
  }
  return staged.executable;
}

let app = null;
const quit = () => app?.kill("SIGTERM");
process.on("SIGINT", quit);
process.on("SIGTERM", quit);

/** Build and run the app; again whenever it exits asking for a rebuild. */
async function launch() {
  const binary = await buildWithPlugins();
  app = spawn(binary, ["--api", api, ...passthrough], {
    cwd: root,
    env: { ...process.env, AUTOPILOT_NATIVE_LAUNCHER: "1" },
    stdio: "inherit",
  });
  app.on("exit", (code) => {
    if (code === RELAUNCH_EXIT_CODE) {
      console.log("[native] rebuilding with this computer's plugins…");
      launch().catch(fail);
      return;
    }
    stopStack();
    process.exit(code ?? 0);
  });
}

function fail(error) {
  console.error(`[native] ${error instanceof Error ? error.message : error}`);
  stopStack();
  process.exit(1);
}

try {
  // The stack first: which plugins to build in is the control plane's answer.
  await ensureStack();
  await launch();
} catch (error) {
  fail(error);
}
