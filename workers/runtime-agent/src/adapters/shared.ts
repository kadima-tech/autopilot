import { execFile } from "node:child_process";
import { mkdir } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import { composeAgentPrompt } from "@autopilot/contracts";
import { openshellEnabled, runHarnessInOpenShell } from "../openshell";
import { spawnGrouped, terminateProcessGroup } from "../process-group";
import { releaseRunEnvironment, runEnvironment } from "../run-environment";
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
 * A harness home that survives across the runs of one workstream.
 *
 * Harness sessions live in their own state directories, so a per-run home means
 * the conversation is unrecoverable by the next turn — the harness reports an id
 * that no longer exists and resumption fails. Anchor on the *common* git dir so
 * every run worktree of the workstream resolves to the same place.
 */
export async function sessionHome(ctx: AdapterContext, name: string): Promise<string> {
  const raw = await git(ctx.worktree, "rev-parse", "--git-common-dir");
  const commonDir = path.isAbsolute(raw) ? raw : path.resolve(ctx.worktree, raw);
  const scope = String(ctx.workstreamId ?? ctx.runId).replace(/[^A-Za-z0-9_-]/g, "");
  const dir = path.join(commonDir, "autopilot", "workstreams", scope, name);
  await mkdir(dir, { recursive: true });
  return dir;
}

/**
 * Stage every change in the worktree except the `.autopilot/` scratch area.
 *
 * Git treats an exclude pathspec that names an already-ignored path as an
 * explicit request to add it — "The following paths are ignored by one of your
 * .gitignore files" — and exits non-zero. Once attachments put `.autopilot/` in
 * `.git/info/exclude`, `:(exclude).autopilot` therefore made every run fail at
 * commit time, surfacing as "Command failed: git add -A -- . :(exclude).autopilot".
 *
 * Stage everything, then unstage the scratch directory: a no-op when it was
 * ignored, and still correct when it was not.
 */
export async function stageWorktree(worktree: string): Promise<void> {
  await git(worktree, "add", "-A", "--", ".");
  await git(worktree, "rm", "-r", "-f", "--cached", "--ignore-unmatch", "--quiet", "--", ".autopilot");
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
  ctx: AdapterContext,
  name: string,
  links: Array<{ from: string; as?: string }>,
): Promise<{ home: string; linked: string[] }> {
  const home = await sessionHome(ctx, name);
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
  /**
   * When present, the adapter opts into the OpenShell backend for profiles that
   * enable it. The run contract (line output, exit status) is identical.
   */
  ctx?: AdapterContext;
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
export async function runHarness(options: HarnessRunOptions): Promise<HarnessRunResult> {
  // Give the harness a shell environment scoped to this run. It is merged here,
  // at the single spawn boundary, so every adapter gets it and a profile cannot
  // accidentally hand the agent the machine's default ports and data dir.
  const ctx = options.ctx;
  const env = ctx ? { ...options.env, ...(await runEnvironment(ctx)) } : options.env;

  try {
    if (ctx && openshellEnabled(ctx)) {
      return await runHarnessInOpenShell(ctx, { ...options, env });
    }
    return await runLocalHarness({ ...options, env });
  } finally {
    if (ctx) releaseRunEnvironment(ctx.runId);
  }
}

function runLocalHarness(options: HarnessRunOptions): Promise<HarnessRunResult> {
  if (options.signal.aborted) {
    return Promise.resolve({ code: 1, stderr: "cancelled by user", timedOut: false, aborted: true });
  }

  const timeoutMs = options.timeoutMs ?? Number(process.env.AUTOPILOT_HARNESS_TIMEOUT_MS ?? 20 * 60 * 1000);

  return new Promise((resolve, reject) => {
    const child = spawnGrouped(options.binary, options.args, {
      cwd: options.cwd,
      env: options.env,
      stdio: ["ignore", "pipe", "pipe"],
    });

    let stderr = "";
    let buffer = "";
    let timedOut = false;
    let settled = false;
    let drainTimer: NodeJS.Timeout | null = null;
    let hardStopTimer: NodeJS.Timeout | null = null;

    const finish = (code: number | null) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (drainTimer) clearTimeout(drainTimer);
      if (hardStopTimer) clearTimeout(hardStopTimer);
      options.signal.removeEventListener("abort", abort);
      if (buffer.trim()) options.onLine?.(buffer);
      resolve({
        code: code ?? 1,
        stderr,
        timedOut,
        aborted: options.signal.aborted,
      });
    };

    // Bound cancellation: a descendant that escaped the group (or a pipe held
    // by something we cannot signal) must not keep the run open forever.
    const stop = () => {
      terminateProcessGroup(child);
      if (hardStopTimer) return;
      hardStopTimer = setTimeout(() => {
        child.stdout?.destroy();
        child.stderr?.destroy();
        finish(null);
      }, 5_000);
      hardStopTimer.unref?.();
    };

    const timer = setTimeout(() => {
      timedOut = true;
      stop();
    }, timeoutMs);

    const abort = () => stop();
    options.signal.addEventListener("abort", abort, { once: true });

    child.stdout?.on("data", (chunk: Buffer) => {
      buffer += chunk.toString("utf8");
      const lines = buffer.split("\n");
      buffer = lines.pop() ?? "";
      for (const line of lines) {
        if (line.trim()) options.onLine?.(line);
      }
    });
    child.stderr?.on("data", (chunk: Buffer) => {
      const text = chunk.toString("utf8");
      stderr += text;
      options.onStderr?.(text);
    });

    child.on("error", (err) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      if (drainTimer) clearTimeout(drainTimer);
      if (hardStopTimer) clearTimeout(hardStopTimer);
      options.signal.removeEventListener("abort", abort);
      reject(err);
    });

    // `exit` is the harness itself finishing. Its descendants may still be
    // running and may hold the stdout/stderr pipes open, so a plain `close`
    // listener can wait forever on `pnpm dev &`. Reap the group and bound the
    // drain instead of waiting for every straggler.
    child.on("exit", (code) => {
      terminateProcessGroup(child, 1_500);
      drainTimer = setTimeout(() => {
        child.stdout?.destroy();
        child.stderr?.destroy();
        finish(code);
      }, 3_000);
      drainTimer.unref?.();
    });

    child.on("close", (code) => finish(code));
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

  // `.autopilot/` is the agents' scratch area for sub-worktrees (see the PR
  // skill). It must never end up in the platform's commit, even if an agent
  // forgot to add it to .git/info/exclude.
  await stageWorktree(ctx.worktree);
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

/**
 * Two layers, deliberately:
 *  1. the run rules (./prompt) — workspace boundaries and what the platform owns;
 *  2. the pull-request contract (packages/contracts) — the lifecycle an agent
 *     has to satisfy, including the `autopilot pr open` hand-off.
 * The rules come first, and claude.ts still sends them as a real system prompt;
 * harnesses with a single message channel get both in one string.
 */
export { AUTOPILOT_RULES, buildSystemPrompt, buildTaskPrompt, IMAGE_TOOL_PROMPT } from "./prompt";
import { AUTOPILOT_RULES, IMAGE_TOOL_PROMPT } from "./prompt";

export function buildPrompt(ctx: AdapterContext): string {
  return [
    AUTOPILOT_RULES,
    "",
    "---",
    "",
    composeAgentPrompt({
      title: ctx.task.title,
      objective: ctx.task.objective,
      worktree: ctx.worktree,
      branch: ctx.branch,
      baseBranch: ctx.baseBranch,
      workstreamBranch: ctx.workstreamBranch,
    }),
    // The pull-request contract above covers `autopilot pr open`; this adds the
    // screenshot hand-off that is available on every run, including local repos.
    ...(ctx.tools?.imageUrl ? ["", IMAGE_TOOL_PROMPT] : []),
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
