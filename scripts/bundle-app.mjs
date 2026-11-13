#!/usr/bin/env node
/**
 * Build a double-clickable macOS app bundle around the local checkout.
 *
 * This is intentionally a launcher, not a distribution artifact: the bundle
 * contains the Electron shell, while `Resources/app-config.json` points at the
 * checkout that owns the API, worker, native client, and data directory. That keeps
 * the desktop app and the terminal development loop on the same source tree
 * (and the same `.data`), which is the useful thing while Autopilot is still a
 * local tool.
 */
import { execFileSync, spawnSync } from "node:child_process";
import { cpSync, existsSync, mkdirSync, readFileSync, renameSync, rmSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");
const desktopDir = path.join(root, "apps", "desktop");
const outDir = path.join(root, "dist");
const appPath = path.join(outDir, "Autopilot.app");
const contents = path.join(appPath, "Contents");

if (process.platform !== "darwin") {
  console.error("app:bundle currently builds a macOS .app; use `pnpm app` on this platform.");
  process.exit(1);
}

console.log("[bundle] building desktop main process");
execFileSync("pnpm", ["--filter", "@autopilot/desktop", "build"], { cwd: root, stdio: "inherit" });

if (!existsSync(path.join(desktopDir, "dist", "main.js"))) {
  console.error("[bundle] apps/desktop/dist/main.js is missing after the build");
  process.exit(1);
}

const requireFromDesktop = createRequire(path.join(desktopDir, "package.json"));
const electronBinary = requireFromDesktop("electron");
if (typeof electronBinary !== "string" || !existsSync(electronBinary)) {
  console.error("[bundle] could not locate the Electron runtime; run `pnpm install` first");
  process.exit(1);
}
const electronApp = path.resolve(electronBinary, "..", "..", "..");

console.log(`[bundle] copying ${path.basename(electronApp)}`);
rmSync(appPath, { recursive: true, force: true });
mkdirSync(outDir, { recursive: true });
cpSync(electronApp, appPath, { recursive: true, verbatimSymlinks: true });

function plistSet(key, value) {
  const plist = path.join(contents, "Info.plist");
  const set = spawnSync("/usr/libexec/PlistBuddy", ["-c", `Set :${key} ${value}`, plist], {
    stdio: "ignore",
  });
  if (set.status !== 0) {
    spawnSync("/usr/libexec/PlistBuddy", ["-c", `Add :${key} string ${value}`, plist], {
      stdio: "ignore",
    });
  }
}

plistSet("CFBundleName", "Autopilot");
plistSet("CFBundleDisplayName", "Autopilot");
plistSet("CFBundleIdentifier", "tech.kadima.autopilot");
plistSet("CFBundleExecutable", "Autopilot");
plistSet("CFBundleIconFile", "autopilot");
plistSet("LSApplicationCategoryType", "public.app-category.developer-tools");
plistSet("NSHighResolutionCapable", "true");

const executable = path.join(contents, "MacOS", "Electron");
const renamed = path.join(contents, "MacOS", "Autopilot");
if (existsSync(executable)) {
  renameSync(executable, renamed);
} else if (!existsSync(renamed)) {
  console.error("[bundle] the copied Electron app has no executable to rename");
  process.exit(1);
}

const icon = path.join(desktopDir, "assets", "icon.icns");
if (existsSync(icon)) cpSync(icon, path.join(contents, "Resources", "autopilot.icns"));

// The app's own main/preload/dist live in Resources/app, exactly as Electron
// expects. No node_modules are needed: the main process only uses Electron and
// Node built-ins.
const appDest = path.join(contents, "Resources", "app");
rmSync(appDest, { recursive: true, force: true });
mkdirSync(appDest, { recursive: true });
cpSync(path.join(desktopDir, "package.json"), path.join(appDest, "package.json"));
cpSync(path.join(desktopDir, "dist"), path.join(appDest, "dist"), { recursive: true });
cpSync(path.join(desktopDir, "splash.html"), path.join(appDest, "splash.html"));
cpSync(path.join(desktopDir, "assets"), path.join(appDest, "assets"), { recursive: true });

// The launcher owns no source. Resolve the checkout explicitly so Finder's
// working directory and PATH cannot change which Autopilot instance it starts.
writeFileSync(
  path.join(contents, "Resources", "app-config.json"),
  `${JSON.stringify({ root }, null, 2)}\n`,
);

// Editing Info.plist invalidates Electron's signature. Ad-hoc signing is enough
// for a locally built app; a distributed build would need a Developer ID.
const sign = spawnSync("codesign", ["--force", "--deep", "--sign", "-", appPath], { stdio: "inherit" });
if (sign.status !== 0) console.warn("[bundle] ad-hoc codesign failed; the app may still open locally");

const size = Number(
  execFileSync("du", ["-sk", appPath], { encoding: "utf8" }).trim().split(/\s+/)[0] ?? 0,
);
const plist = readFileSync(path.join(contents, "Info.plist"), "utf8");
const version = /<key>CFBundleShortVersionString<\/key>\s*<string>([^<]+)<\/string>/.exec(plist)?.[1] ?? "?";

console.log("");
console.log(`  Built ${path.relative(root, appPath)}`);
console.log(`  Electron ${version} · ${Math.round(size / 1024)} MB`);
console.log(`  Starts Autopilot from ${root}`);
console.log("");
console.log("  Double-click it in Finder, or:");
console.log(`    open "${appPath}"`);
console.log("");
