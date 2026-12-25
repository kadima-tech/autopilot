#!/usr/bin/env node
import { execFileSync, spawnSync } from "node:child_process";
import path from "node:path";

const root = path.resolve(import.meta.dirname, "..");
const native = path.join(root, "apps", "native") + path.sep;
const metadata = JSON.parse(
  execFileSync("cargo", ["metadata", "--no-deps", "--format-version", "1"], { cwd: root, encoding: "utf8", maxBuffer: 64 * 1024 * 1024 }),
);
const packages = metadata.packages.filter((pkg) => pkg.manifest_path.startsWith(native)).flatMap((pkg) => ["-p", pkg.name]);
if (packages.length === 0) {
  console.error("[native-cargo] no workspace package lives under apps/native");
  process.exit(1);
}
const [command, ...rest] = process.argv.slice(2);
const run = spawnSync("cargo", [command, ...packages, ...rest], { cwd: root, stdio: "inherit" });
process.exit(run.status ?? 1);
