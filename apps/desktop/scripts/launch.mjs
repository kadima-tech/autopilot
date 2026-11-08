#!/usr/bin/env node
/**
 * Launch Electron with a clean environment.
 *
 * The DSH/agent runtime and some Node wrappers export ELECTRON_RUN_AS_NODE=1.
 * That variable makes the Electron binary behave like plain Node, which is the
 * last thing a GUI launch wants, so strip it (and its console-attach sibling)
 * before spawning.
 *
 * On macOS the menu-bar and dock name come from the running app bundle, not
 * from app.setName(), so development uses a branded copy of the Electron
 * runtime instead of the stock Electron.app.
 */
import { spawn, spawnSync } from "node:child_process";
import {
  cpSync,
  existsSync,
  mkdirSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";

const APP_NAME = "Autopilot";
const desktopDir = path.resolve(import.meta.dirname, "..");
const require = createRequire(path.join(desktopDir, "package.json"));
const electron = require("electron");

if (typeof electron !== "string" || !existsSync(electron)) {
  console.error(
    "[desktop] Electron runtime is missing. Run `pnpm install` (or `pnpm rebuild electron`) first.",
  );
  process.exit(1);
}

function setPlistValue(plist, key, value) {
  const set = spawnSync("/usr/libexec/PlistBuddy", ["-c", `Set :${key} ${value}`, plist], {
    stdio: "ignore",
  });
  if (set.status !== 0) {
    spawnSync("/usr/libexec/PlistBuddy", ["-c", `Add :${key} string ${value}`, plist], {
      stdio: "ignore",
    });
  }
}

/**
 * Build (once) a copy of Electron.app whose bundle name is Autopilot. macOS
 * reads that name from Info.plist at launch, so patching the shared Electron.app
 * in node_modules would either be invisible or break every checkout at once.
 */
function brandedMacExecutable() {
  if (process.platform !== "darwin") return electron;

  const electronApp = path.resolve(electron, "..", "..", "..");
  const electronVersion = JSON.parse(
    readFileSync(path.join(path.dirname(require.resolve("electron")), "package.json"), "utf8"),
  ).version;
  const root = path.resolve(desktopDir, "..", "..");
  const shellRoot = path.join(root, ".data", "electron-shell");
  const appBundle = path.join(shellRoot, `${APP_NAME}.app`);
  // Keep Electron's executable name: Electron only treats a launch as the
  // default (unpackaged) app when that name is Electron, and the dev flow
  // depends on app.isPackaged being false.
  const executable = path.join(appBundle, "Contents", "MacOS", "Electron");
  const stampFile = path.join(shellRoot, "stamp");
  const stamp = `${electronVersion}\n${electronApp}`;

  if (existsSync(executable) && existsSync(stampFile) && readFileSync(stampFile, "utf8").trim() === stamp) {
    return executable;
  }

  console.log(`[desktop] building branded ${APP_NAME}.app shell`);
  rmSync(appBundle, { recursive: true, force: true });
  mkdirSync(shellRoot, { recursive: true });
  cpSync(electronApp, appBundle, { recursive: true, verbatimSymlinks: true });

  const plist = path.join(appBundle, "Contents", "Info.plist");
  setPlistValue(plist, "CFBundleName", APP_NAME);
  setPlistValue(plist, "CFBundleDisplayName", APP_NAME);
  setPlistValue(plist, "CFBundleIdentifier", "tech.kadima.autopilot");

  const icon = path.join(desktopDir, "assets", "icon.icns");
  if (existsSync(icon)) {
    cpSync(icon, path.join(appBundle, "Contents", "Resources", "autopilot.icns"));
    setPlistValue(plist, "CFBundleIconFile", "autopilot");
  }

  if (!existsSync(executable)) {
    console.error("[desktop] the Electron runtime has no executable to launch");
    process.exit(1);
  }

  // Patching Info.plist invalidates Electron's signature. Ad-hoc signing is
  // enough for a local development runtime.
  const sign = spawnSync("codesign", ["--force", "--deep", "--sign", "-", appBundle], {
    stdio: "ignore",
  });
  if (sign.status !== 0) {
    console.warn("[desktop] ad-hoc codesign failed; macOS may refuse to launch the app shell");
  }

  writeFileSync(stampFile, `${stamp}\n`);
  return executable;
}

const env = { ...process.env };
delete env.ELECTRON_RUN_AS_NODE;
delete env.ELECTRON_NO_ATTACH_CONSOLE;

// Escape hatch for restricted sandboxes or unusual display setups, e.g.
// AUTOPILOT_ELECTRON_ARGS="--no-sandbox --remote-debugging-port=9223".
const extraArgs = (process.env.AUTOPILOT_ELECTRON_ARGS ?? "")
  .split(/\s+/)
  .map((arg) => arg.trim())
  .filter(Boolean);

const child = spawn(brandedMacExecutable(), [".", ...extraArgs, ...process.argv.slice(2)], {
  cwd: desktopDir,
  env,
  stdio: "inherit",
});

child.on("exit", (code, signal) => {
  if (signal) process.kill(process.pid, signal);
  else process.exit(code ?? 0);
});
