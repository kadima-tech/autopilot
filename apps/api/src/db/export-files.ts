import { execFile, spawn } from "node:child_process";
import { createReadStream, createWriteStream, existsSync } from "node:fs";
import { mkdir, mkdtemp, readdir, readFile, rm, stat, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { pipeline } from "node:stream/promises";
import { promisify } from "node:util";
import { createGzip } from "node:zlib";

const run = promisify(execFile);

/**
 * Which parts of a data directory a cluster install needs.
 *
 * The database moves to Postgres; the files the API still reads from DATA_DIR
 * are the attachment blobs, the bare repository mirrors (which hold every
 * workstream branch, committed or not yet pushed) and the seed repository that
 * the demo project's mirror points at. Everything else is rebuilt or belongs to
 * this machine.
 */
const SHIP: Record<string, string> = {
  attachments: "attachment blobs (content-addressed; the database keeps only their sha256)",
  repos: "bare repository mirrors: every workstream branch lives here",
  seed: "the demo project's source repository (its mirror's origin)",
};

const SKIP: Record<string, string> = {
  pgdata: "the embedded database; its rows are exported to Postgres",
  worktrees: "recreated from the mirror's branches on the next turn",
  design: "per-turn scratch space of design agents",
  planning: "per-turn scratch space of PM chats",
  breakouts: "per-turn scratch space of breakout chats",
  desktop: "desktop app cache on this machine",
  "electron-shell": "desktop shell build cache on this machine",
  "install-id": "identifies this install; the target keeps its own so its runtimes match it",
  "autopilot.lock": "process lock of this install",
  "restart.request": "in-app update request of this install",
};

/** Git keeps linked-worktree bookkeeping inside the mirror; without the worktrees it only blocks re-creating them. */
const MIRROR_WORKTREE_ADMIN = "repos/*.git/worktrees";

export interface FileEntry {
  path: string;
  bytes: number;
  reason: string;
}

export interface FileRewrite {
  file: string;
  before: string;
  after: string;
}

export interface FilePlan {
  root: string;
  ship: FileEntry[];
  skip: FileEntry[];
  unknown: FileEntry[];
  /** Files inside shipped directories whose content names the old data directory. */
  rewrites: FileRewrite[];
  excluded: string[];
  /** Worktrees with changes that are not committed to their branch; those changes are not shipped. */
  dirtyWorktrees: string[];
  worktreesChecked: number;
}

async function sizeOf(target: string): Promise<number> {
  try {
    const info = await stat(target);
    if (!info.isDirectory()) return info.size;
    const { stdout } = await run("du", ["-sk", target], { maxBuffer: 1024 * 1024 });
    return Number(stdout.trim().split(/\s+/)[0] ?? 0) * 1024;
  } catch {
    return 0;
  }
}

async function worktreeDirs(root: string): Promise<string[]> {
  const base = path.join(root, "worktrees");
  if (!existsSync(base)) return [];
  const found: string[] = [];
  for (const workstream of await readdir(base)) {
    const home = path.join(base, workstream, "home");
    if (existsSync(path.join(home, ".git"))) found.push(home);
    const runs = path.join(base, workstream, "runs");
    if (!existsSync(runs)) continue;
    for (const runId of await readdir(runs)) {
      const dir = path.join(runs, runId);
      if (existsSync(path.join(dir, ".git"))) found.push(dir);
    }
  }
  return found;
}

/** `--no-optional-locks` keeps `git status` from refreshing the index, so the check writes nothing. */
async function isDirty(dir: string): Promise<boolean> {
  try {
    const { stdout } = await run("git", ["--no-optional-locks", "-C", dir, "status", "--porcelain"], {
      timeout: 60_000,
      maxBuffer: 16 * 1024 * 1024,
    });
    return stdout.trim().length > 0;
  } catch {
    return false;
  }
}

export async function planDataFiles(
  root: string,
  prefixes: { source: string; target: string },
  options: { checkWorktrees?: boolean } = {},
): Promise<FilePlan> {
  const entries = existsSync(root) ? (await readdir(root)).sort() : [];
  const plan: FilePlan = {
    root,
    ship: [],
    skip: [],
    unknown: [],
    rewrites: [],
    excluded: [MIRROR_WORKTREE_ADMIN],
    dirtyWorktrees: [],
    worktreesChecked: 0,
  };
  for (const name of entries) {
    const bytes = await sizeOf(path.join(root, name));
    if (SHIP[name]) plan.ship.push({ path: name, bytes, reason: SHIP[name]! });
    else if (SKIP[name]) plan.skip.push({ path: name, bytes, reason: SKIP[name]! });
    else if (name.startsWith("pgdata") || name.startsWith(".")) plan.skip.push({ path: name, bytes, reason: "a database copy or hidden file" });
    else plan.unknown.push({ path: name, bytes, reason: "not used by this build; not shipped" });
  }

  const repos = path.join(root, "repos");
  if (existsSync(repos)) {
    for (const mirror of (await readdir(repos)).sort()) {
      const config = path.join(repos, mirror, "config");
      if (!existsSync(config)) continue;
      const before = await readFile(config, "utf8");
      const after = rewriteConfig(before, prefixes.source, prefixes.target);
      if (after !== before) plan.rewrites.push({ file: path.join("repos", mirror, "config"), before, after });
    }
  }

  if (options.checkWorktrees !== false) {
    const dirs = await worktreeDirs(root);
    plan.worktreesChecked = dirs.length;
    const queue = [...dirs];
    await Promise.all(
      Array.from({ length: 8 }, async () => {
        for (let dir = queue.shift(); dir; dir = queue.shift()) {
          if (await isDirty(dir)) plan.dirtyWorktrees.push(path.relative(root, dir));
        }
      }),
    );
    plan.dirtyWorktrees.sort();
  }
  return plan;
}

/** Rewrite path values in a git config (`url = /old/data/seed/x`) that sit under the source prefix. */
export function rewriteConfig(config: string, source: string, target: string): string {
  return config.replace(/^(\s*[A-Za-z][\w-]*\s*=\s*)(.*)$/gm, (line, lead: string, value: string) => {
    if (value === source || value.startsWith(`${source}/`)) return `${lead}${target}${value.slice(source.length)}`;
    return line;
  });
}

/**
 * Write the shipped directories to a gzip tarball rooted at the data directory,
 * with rewritten copies of the files that named the old path.
 *
 * The rewritten copies are appended to an uncompressed archive in a second
 * step: an `--exclude` for the original would also drop the copy, which has the
 * same name. The temporary archive sits next to `out`.
 */
export async function writeDataTarball(plan: FilePlan, out: string): Promise<number> {
  const staging = await mkdtemp(path.join(os.tmpdir(), "autopilot-export-files-"));
  await mkdir(path.dirname(out), { recursive: true });
  const archive = `${out}.partial.tar`;
  try {
    for (const rewrite of plan.rewrites) {
      const file = path.join(staging, rewrite.file);
      await mkdir(path.dirname(file), { recursive: true });
      await writeFile(file, rewrite.after, "utf8");
    }
    const common = process.platform === "darwin" ? ["--no-mac-metadata", "--no-xattrs"] : [];
    const create = ["-cf", archive, ...common];
    for (const pattern of plan.excluded) create.push("--exclude", pattern);
    for (const rewrite of plan.rewrites) create.push("--exclude", rewrite.file);
    create.push("-C", plan.root, ...plan.ship.map((entry) => entry.path));
    await tar(create);
    if (plan.rewrites.length > 0) await tar(["-rf", archive, ...common, "-C", staging, ...plan.rewrites.map((r) => r.file)]);
    await pipeline(createReadStream(archive), createGzip(), createWriteStream(out));
    return (await stat(out)).size;
  } finally {
    await rm(archive, { force: true });
    await rm(staging, { recursive: true, force: true });
  }
}

function tar(args: string[]): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    // COPYFILE_DISABLE keeps macOS tar from adding AppleDouble `._*` files.
    const child = spawn("tar", args, { stdio: ["ignore", "inherit", "inherit"], env: { ...process.env, COPYFILE_DISABLE: "1" } });
    child.on("error", reject);
    child.on("exit", (code) => (code === 0 ? resolve() : reject(new Error(`tar ${args[0]} exited with ${code}`))));
  });
}

export function formatBytes(bytes: number): string {
  if (bytes >= 1024 ** 3) return `${(bytes / 1024 ** 3).toFixed(1)} GB`;
  if (bytes >= 1024 ** 2) return `${(bytes / 1024 ** 2).toFixed(1)} MB`;
  if (bytes >= 1024) return `${(bytes / 1024).toFixed(0)} KB`;
  return `${bytes} B`;
}

export function formatFilePlan(plan: FilePlan): string {
  const lines = [`Files in ${plan.root}:`];
  const row = (entry: FileEntry) => `  ${entry.path.padEnd(18)} ${formatBytes(entry.bytes).padStart(9)}  ${entry.reason}`;
  lines.push(" ship:");
  for (const entry of plan.ship) lines.push(row(entry));
  lines.push(`   excluding ${plan.excluded.join(", ")} (linked-worktree bookkeeping)`);
  for (const rewrite of plan.rewrites) lines.push(`   rewriting ${rewrite.file} (paths under the old data directory)`);
  lines.push(" leave behind:");
  for (const entry of plan.skip) lines.push(row(entry));
  for (const entry of plan.unknown) lines.push(row(entry));
  if (plan.worktreesChecked > 0) {
    if (plan.dirtyWorktrees.length === 0) {
      lines.push(` ${plan.worktreesChecked} worktree(s) checked: no uncommitted changes.`);
    } else {
      lines.push(
        ` WARNING: ${plan.dirtyWorktrees.length} of ${plan.worktreesChecked} worktree(s) have changes that are not committed to their branch ` +
          "and will not move (commit them, or accept losing them):",
      );
      for (const dir of plan.dirtyWorktrees) lines.push(`   ${dir}`);
    }
  }
  return lines.join("\n");
}
