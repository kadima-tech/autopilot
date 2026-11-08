#!/usr/bin/env node
/**
 * Some restricted developer sandboxes install the `electron` package but block
 * its postinstall from writing the runtime into node_modules (or from touching
 * the user-wide Electron cache). In that state `require("electron")` throws and
 * `pnpm app` would be dead on arrival.
 *
 * Repair from an already-downloaded zip when one is available. This is only a
 * fallback for local development; a normal `pnpm install` leaves this script as
 * a no-op.
 */
import { spawnSync } from "node:child_process";
import { existsSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import os from "node:os";
import path from "node:path";

const desktopDir = path.resolve(import.meta.dirname, "..");
const electronDir = path.join(desktopDir, "node_modules", "electron");
const requireFromDesktop = createRequire(path.join(desktopDir, "package.json"));

function platformPath() {
  switch (process.platform) {
    case "darwin":
      return "Electron.app/Contents/MacOS/Electron";
    case "win32":
      return "electron.exe";
    default:
      return "electron";
  }
}

function installed() {
  try {
    const executable = requireFromDesktop("electron");
    return typeof executable === "string" && existsSync(executable);
  } catch {
    return false;
  }
}

if (installed()) process.exit(0);

const pkgPath = path.join(electronDir, "package.json");
if (!existsSync(pkgPath)) {
  console.error("[desktop] Electron is not installed. Run `pnpm install` first.");
  process.exit(1);
}
const version = JSON.parse(readFileSync(pkgPath, "utf8")).version;
const expected = `electron-v${version}-${process.platform}-${process.arch}.zip`;

function findZip(root, depth = 0) {
  if (!existsSync(root) || depth > 2) return null;
  let entries;
  try {
    entries = readdirSync(root, { withFileTypes: true });
  } catch {
    return null;
  }
  for (const entry of entries) {
    const full = path.join(root, entry.name);
    if (entry.isFile() && entry.name === expected) return full;
    if (entry.isDirectory()) {
      const nested = findZip(full, depth + 1);
      if (nested) return nested;
    }
  }
  return null;
}

const zip =
  findZip(path.join(os.homedir(), "Library", "Caches", "electron")) ??
  findZip(path.join(os.homedir(), ".cache", "electron")) ??
  findZip(path.join(desktopDir, "..", "..", ".data", "electron-cache"));

if (!zip) {
  console.error(
    `[desktop] Electron ${version} is installed but its runtime is missing, and no ${expected} was found in the local cache.`,
  );
  console.error("[desktop] Run `pnpm rebuild electron` with network access, then try again.");
  process.exit(1);
}

console.log(`[desktop] repairing Electron ${version} from ${zip}`);
const dist = path.join(electronDir, "dist");
const unzip =
  process.platform === "win32"
    ? spawnSync("tar", ["-xf", zip, "-C", dist], { stdio: "inherit" })
    : spawnSync("unzip", ["-q", "-o", zip, "-d", dist], { stdio: "inherit" });
if (unzip.status !== 0) {
  console.error("[desktop] could not extract the Electron runtime");
  process.exit(1);
}
writeFileSync(path.join(electronDir, "path.txt"), platformPath());

if (!installed()) {
  console.error("[desktop] Electron repair did not produce a runnable executable");
  process.exit(1);
}
console.log("[desktop] Electron runtime repaired");
