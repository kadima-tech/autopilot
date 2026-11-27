/**
 * Reading the checkout: the one place that knows where the repository root is
 * and which folders are never source (dependencies, build output, runtime data).
 */
import { existsSync, readdirSync, readFileSync, statSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

export const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");

/** Folders that hold no source of ours. */
const IGNORED_DIRS = new Set([
  "node_modules",
  "target",
  ".git",
  ".data",
  ".data-preview",
  ".data-native",
  ".autopilot",
  "dist",
  "archive",
]);

export function abs(relative: string): string {
  return path.join(REPO_ROOT, relative);
}

export function read(relative: string): string {
  return readFileSync(abs(relative), "utf8");
}

export function readJson<T = unknown>(relative: string): T {
  return JSON.parse(read(relative)) as T;
}

/** Files the generator is about to write: checks treat them as present before they are on disk. */
const pending = new Set<string>();

export function setPendingFiles(files: Iterable<string>): void {
  pending.clear();
  for (const file of files) pending.add(file);
}

export function exists(relative: string): boolean {
  return pending.has(relative) || existsOnDisk(relative);
}

/** Whether the file is on disk now, whatever the generator is about to write. */
export function existsOnDisk(relative: string): boolean {
  return existsSync(abs(relative));
}

export function isDirectory(relative: string): boolean {
  return exists(relative) && statSync(abs(relative)).isDirectory();
}

/** Every file under `dir` (repository-relative, `/`-separated) whose name passes `accept`. */
export function walk(dir: string, accept: (file: string) => boolean = () => true): string[] {
  const found: string[] = [];
  const visit = (relative: string) => {
    if (!isDirectory(relative)) return;
    for (const entry of readdirSync(abs(relative), { withFileTypes: true })) {
      if (IGNORED_DIRS.has(entry.name)) continue;
      const child = relative ? `${relative}/${entry.name}` : entry.name;
      if (entry.isDirectory()) visit(child);
      else if (accept(child)) found.push(child);
    }
  };
  visit(dir);
  return found.sort();
}

/** Immediate sub-folders of `dir`, sorted. */
export function folders(dir: string): string[] {
  if (!isDirectory(dir)) return [];
  return readdirSync(abs(dir), { withFileTypes: true })
    .filter((entry) => entry.isDirectory() && !IGNORED_DIRS.has(entry.name))
    .map((entry) => `${dir}/${entry.name}`)
    .sort();
}

/** Test code and test scaffolding: not part of what the product serves. */
export function isTestFile(file: string): boolean {
  return /\.test\.[cm]?[jt]s$/.test(file) || /(^|\/)(test-support|testing|test-setup)\.ts$/.test(file) || /\.fixture\.ts$/.test(file);
}
