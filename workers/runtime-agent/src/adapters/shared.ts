import { spawn } from "node:child_process";
import { execFile } from "node:child_process";
import { mkdir } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import type { AdapterContext, AdapterResult } from "./types";

const run = promisify(execFile);

export const GIT_ENV = {
  ...process.env,
  GIT_AUTHOR_NAME: "Autopilot",
  GIT_AUTHOR_EMAIL: "agent@localhost",
  GIT_COMMITTER_NAME: "Autopilot",
  GIT_COMMITTER_EMAIL: "agent@localhost",
};

export async function git(cwd: string, ...args: string[]): Promise<string> {
  const { stdout } = await run("git", args, { cwd, env: GIT_ENV, maxBuffer: 32 * 1024 * 1024 });
  return stdout.trim();
}

/**
 * A writable home inside the run's git dir.
 *
 * Every harness wants somewhere to keep state, and none of them should get the
 * user's home: concurrent runs would share one database, and a read-only home
 * (sandbox, container, managed machine) makes them die on startup. Git dirs are
 * always writable when the worktree is, are never committed, and are reclaimed
 * with the worktree.
 */
export async function stateHome(worktree: string, name: string): Promise<string> {
  const gitDir = await git(worktree, "rev-parse", "--absolute-git-dir");
  const home = path.join(gitDir, "autopilot", name);
  await mkdir(home, { recursive: true });
  return home;
}

/**
 * A per-run home for a harness, with credential files linked back to the user's
 * real home.
 *
 * Isolating state is right (concurrent runs, no cross-talk, works when the real
 * home is read-only). Losing the login is not. So auth/config files are
 * symlinked from the ambient directory: the harness sees its own state and the
 * user's credentials, and a token refresh still writes through to the original.
 */
export async function isolatedHome(
  worktree: string,
  name: string,
  links: Array<{ from: string; as?: string }>,
): Promise<{ home: string; linked: string[] }> {
  const home = await stateHome(worktree, name);
  const linked = await linkInto(home, links);
  return { home, linked };
}

/**
 * Link credential files into a harness home.
 *
 * Used for the isolated home *and* for a profile-supplied config directory: a
 * settings-only profile would otherwise point the harness at an empty directory
 * and lose the user's login.
 */
export async function linkInto(
  dir: string,
  links: Array<{ from: string; as?: string }>,
): Promise<string[]> {
  const { symlink, rm, mkdir } = await import("node:fs/promises");
  const { existsSync } = await import("node:fs");
  const home = dir;
  await mkdir(home, { recursive: true });
  const linked: string[] = [];

  for (const link of links) {
    if (!link.from || !existsSync(link.from)) continue;
    const target = path.join(home, link.as ?? path.basename(link.from));
    await rm(target, { force: true, recursive: true }).catch(() => undefined);
    await symlink(link.from, target).catch(() => undefined);
    linked.push(path.basename(target));
  }
  return linked;
}

export interface HarnessRunOptions {
  binary: string;
  args: string[];
  cwd: string;
  env: NodeJS.ProcessEnv;
  signal: AbortSignal;
  timeoutMs?: number;
  onLine?: (line: string) => void;
  onStderr?: (chunk: string) => void;
}

export interface HarnessRunResult {
  code: number;
  stderr: string;
  timedOut: boolean;
  aborted: boolean;
}

/**
 * Spawn a harness and stream its stdout line by line.
 *
 * All harnesses here emit newline-delimited output (JSON or text). Keeping the
 * reading in one place means the timeout/abort/error semantics are identical
 * whichever CLI is being driven.
 */
export function runHarness(options: HarnessRunOptions): Promise<HarnessRunResult> {
  const timeoutMs = options.timeoutMs ?? Number(process.env.AUTOPILOT_HARNESS_TIMEOUT_MS ?? 20 * 60 * 1000);

  return new Promise((resolve, reject) => {
    const child = spawn(options.binary, options.args, {
      cwd: options.cwd,
      env: options.env,
      stdio: ["ignore", "pipe", "pipe"],
    });

    let stderr = "";
    let buffer = "";
    let timedOut = false;

    const timer = setTimeout(() => {
      timedOut = true;
      child.kill("SIGTERM");
    }, timeoutMs);

    child.stdout.on("data", (chunk: Buffer) => {
      buffer += chunk.toString("utf8");
      const lines = buffer.split("\n");
      buffer = lines.pop() ?? "";
      for (const line of lines) {
        if (line.trim()) options.onLine?.(line);
      }
    });
    child.stderr.on("data", (chunk: Buffer) => {
      const text = chunk.toString("utf8");
      stderr += text;
      options.onStderr?.(text);
    });

    const abort = () => child.kill("SIGTERM");
    options.signal.addEventListener("abort", abort, { once: true });

    child.on("error", (err) => {
      clearTimeout(timer);
      options.signal.removeEventListener("abort", abort);
      reject(err);
    });
    child.on("close", (code) => {
      clearTimeout(timer);
      options.signal.removeEventListener("abort", abort);
      if (buffer.trim()) options.onLine?.(buffer);
      resolve({
        code: code ?? 1,
        stderr,
        timedOut,
        aborted: options.signal.aborted,
      });
    });
  });
}

export function failMessage(result: HarnessRunResult, harness: string, lastError: string): string {
  if (result.aborted) return "cancelled by user";
  if (result.timedOut) return `${harness} timed out`;
  // Harness errors are often Rust/Node dumps where the first lines carry the
  // reason and the tail carries the payload, so keep both ends.
  const lines = result.stderr.split("\n").filter(Boolean);
  const head = lines.slice(0, 4);
  const tail = lines.length > 8 ? lines.slice(-4) : [];
  const detail =
    lastError || (lines.length ? [...head, ...(tail.length ? ["…", ...tail] : [])].join("\n") : "no output");
  return `${harness} exited with ${result.code}: ${detail}`;
}

/**
 * Commit whatever the harness produced, and report it as events.
 *
 * The platform owns the commit in every adapter — that is what keeps a PR a
 * single clean branch regardless of whether the harness also manages worktrees.
 */
export async function finalizeRun(
  ctx: AdapterContext,
  options: { lastText: string; toolCalls: number; fallbackSummary: string },
): Promise<AdapterResult> {
  ctx.emit("run.progress", { message: "Committing harness changes", step: 2, total: 3 });

  await git(ctx.worktree, "add", "-A");
  const status = await git(ctx.worktree, "status", "--porcelain");
  if (!status) {
    return { summary: options.lastText.slice(0, 400) || options.fallbackSummary };
  }

  const subject = ctx.task.title.slice(0, 72);
  await git(ctx.worktree, "commit", "-m", subject);
  const sha = await git(ctx.worktree, "rev-parse", "HEAD");
  const numstat = await git(ctx.worktree, "show", "--numstat", "--format=", "HEAD");

  for (const line of numstat.split("\n").filter(Boolean)) {
    const [add, del, file] = line.split("\t");
    ctx.emit("file.changed", { path: file ?? "", additions: Number(add) || 0, deletions: Number(del) || 0 });
  }
  ctx.emit("git.commit", { sha, subject, branch: ctx.branch });
  ctx.emit("run.progress", { message: "Committed", step: 3, total: 3 });

  return {
    summary: `${options.lastText.slice(0, 240) || "Completed"} (commit ${sha.slice(0, 7)}, ${options.toolCalls} tool calls)`,
  };
}

/** Compose the prompt the platform hands to a harness, identically for all of them. */
export function buildPrompt(ctx: AdapterContext): string {
  return [
    ctx.task.title,
    "",
    ctx.task.objective || "Complete the task described above.",
    "",
    "Work only inside the current directory. Commit nothing; the platform handles git.",
    ...(ctx.tools
      ? [
          "",
          "## Open the pull request",
          "When the work is ready, the pull request title and description are yours to write.",
          "Run this once, as the final step:",
          "",
          "    autopilot pr open --title \"<concise title>\" --body \"<what changed and why>\"",
          "",
          "The platform commits the work and opens the pull request when this run finishes.",
          "Do not push, and do not create the pull request with gh/glab — the platform owns git.",
        ]
      : []),
  ].join("\n");
}

/** Settings come from the profile; adapters read them with sane fallbacks. */
export function setting(ctx: AdapterContext, key: string): string | undefined {
  const value = ctx.profile?.settings?.[key];
  if (value === undefined || value === null || value === "") return undefined;
  return String(value);
}

export function flagSetting(ctx: AdapterContext, key: string): boolean {
  const value = ctx.profile?.settings?.[key];
  return value === true || value === "true";
}

/** Split a comma-separated settings value into a list. */
export function listSetting(ctx: AdapterContext, key: string): string[] {
  const value = setting(ctx, key);
  return value ? value.split(",").map((part) => part.trim()).filter(Boolean) : [];
}

export function extraArgs(ctx: AdapterContext): string[] {
  const value = setting(ctx, "extraArgs");
  if (!value) return [];
  // Deliberately simple: split on whitespace. Anyone needing embedded spaces can
  // use the harness's own config file instead.
  return value.split(/\s+/).filter(Boolean);
}

/** Re-exported so adapters import everything from one place. */
export { harnessBinary } from "../harnesses";
