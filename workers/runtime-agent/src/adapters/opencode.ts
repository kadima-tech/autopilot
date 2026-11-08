import { spawn } from "node:child_process";
import { execFile } from "node:child_process";
import { mkdir } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import { applyProfile } from "../profile";
import { harnessBinary } from "./shared";
import type { Adapter, AdapterContext } from "./types";

const run = promisify(execFile);

const GIT_ENV = {
  ...process.env,
  GIT_AUTHOR_NAME: "Autopilot",
  GIT_AUTHOR_EMAIL: "agent@localhost",
  GIT_COMMITTER_NAME: "Autopilot",
  GIT_COMMITTER_EMAIL: "agent@localhost",
};

async function git(cwd: string, ...args: string[]): Promise<string> {
  const { stdout } = await run("git", args, { cwd, env: GIT_ENV, maxBuffer: 32 * 1024 * 1024 });
  return stdout.trim();
}

/**
 * Harnesses keep mutable state (session DB, logs, snapshots, tool output) under
 * the user's data dir. Sharing one home across concurrent runs means write
 * contention on a single SQLite file, cross-run session bleed, and a harness
 * that dies outright when its data dir is not writable (sandboxed agent
 * runners, read-only homes, containers).
 *
 * So every run gets its own data home, placed inside the run's git dir: it is
 * always writable if the worktree is, it is never part of a commit, and it is
 * reclaimed with the worktree. Model credentials live in the config dir, which
 * we deliberately leave alone.
 */
async function stateHome(worktree: string): Promise<string> {
  const gitDir = await git(worktree, "rev-parse", "--absolute-git-dir");
  const home = path.join(gitDir, "autopilot", "opencode-home");
  await mkdir(path.join(home, "data"), { recursive: true });
  await mkdir(path.join(home, "cache"), { recursive: true });
  await mkdir(path.join(home, "state"), { recursive: true });
  return home;
}

interface OpenCodeEvent {
  type?: string;
  error?: { name?: string; data?: { message?: string; ref?: string } };
  part?: {
    type?: string;
    text?: string;
    tool?: string;
    state?: {
      status?: string;
      input?: Record<string, unknown>;
      output?: string;
      title?: string;
    };
  };
}

const DEFAULT_TIMEOUT_MS = 20 * 60 * 1000;

/**
 * Real harness adapter.
 *
 * The platform — not the harness — owns the worktree, the branch and the
 * commit. OpenCode is pointed at a directory we created and told to work
 * there; we then commit whatever it produced. That keeps PRs clean even if a
 * harness also manages worktrees internally.
 *
 * Verified against `opencode run --format json` (CLI 1.18.x). That CLI emits
 * newline-delimited events of the shape:
 *   { type: "step_start" | "step_finish" | "text" | "tool_use" | "error", part? }
 * with tool state nested under `part.state` and errors under `error.data`. The
 * mapper below follows that contract and keeps unknown parts as progress rather
 * than dropping them.
 */
export const runOpenCode: Adapter = async (ctx: AdapterContext) => {
  const binary = harnessBinary("opencode", "opencode");
  const model = ctx.model?.includes("/") ? ctx.model : process.env.OPENCODE_MODEL ?? "opencode/big-pickle";
  const prompt = [
    ctx.task.title,
    "",
    ctx.task.objective || "Complete the task described above.",
    "",
    "Work only inside the current directory. Commit nothing; the platform handles git.",
  ].join("\n");

  const home = await stateHome(ctx.worktree);
  ctx.emit("run.progress", { message: `Starting OpenCode (${model})`, step: 1, total: 3 });

  // An imported profile wins over the ambient config: that is the point of
  // selecting one. Applied before spawning so the harness reads it at startup.
  const profileEnv = ctx.profile ? await applyProfile(ctx.worktree, ctx.profile) : {};

  const env: NodeJS.ProcessEnv = {
    ...process.env,
    ...profileEnv,
    // Isolate harness state per run; see stateHome().
    XDG_DATA_HOME: path.join(home, "data"),
    XDG_CACHE_HOME: path.join(home, "cache"),
    XDG_STATE_HOME: path.join(home, "state"),
    // Keep harness output machine-readable and never interactive.
    NO_COLOR: "1",
    CI: "1",
  };

  const timeoutMs = Number(process.env.AUTOPILOT_HARNESS_TIMEOUT_MS ?? DEFAULT_TIMEOUT_MS);
  const child = spawn(binary, ["run", "--format", "json", "--dir", ctx.worktree, "-m", model, prompt], {
    cwd: ctx.worktree,
    env,
    stdio: ["ignore", "pipe", "pipe"],
  });

  let stderr = "";
  let stdoutError = "";
  let lastText = "";
  let toolCalls = 0;
  let buffer = "";

  const onEvent = (evt: OpenCodeEvent) => {
    const type = String(evt.type ?? "");
    const part = evt.part;

    if (type === "reasoning" || part?.type === "reasoning") {
      // OpenCode keeps model reasoning in a separate part; it is context for
      // the user, not the answer, so it must not be merged into agent.message.
      const text = part?.text ?? "";
      if (text.trim()) ctx.emit("agent.thinking", { text });
      return;
    }

    if (type === "text") {
      const text = part?.text ?? "";
      if (text.trim()) {
        lastText = text;
        ctx.emit("agent.message", { text });
      }
      return;
    }

    if (type === "tool_use") {
      toolCalls += 1;
      const state = part?.state ?? {};
      ctx.emit("tool.call", {
        name: part?.tool ?? "tool",
        args: state.input ?? {},
        ok: state.status !== "error",
        output: String(state.output ?? "").slice(0, 4000),
      });
      if (state.title) {
        ctx.emit("run.progress", { message: `${part?.tool ?? "tool"}: ${state.title}` });
      }
      return;
    }

    if (type === "error") {
      const message = evt.error?.data?.message ?? evt.error?.name ?? "unknown error";
      stdoutError = evt.error?.data?.ref ? `${message} (ref ${evt.error.data.ref})` : message;
      ctx.emit("agent.message", { text: `Error: ${stdoutError}` });
      return;
    }

    if (type === "step_finish") {
      const reason = (evt.part as unknown as { reason?: string })?.reason;
      if (reason && reason !== "stop") {
        ctx.emit("run.progress", { message: `step ${reason}`, step: 1, total: 3 });
      }
    }
  };

  const onLine = (line: string) => {
    if (!line.trim()) return;
    try {
      onEvent(JSON.parse(line) as OpenCodeEvent);
    } catch {
      /* Harness may print non-JSON noise; ignore it. */
    }
  };

  child.stdout.on("data", (chunk: Buffer) => {
    buffer += chunk.toString("utf8");
    const lines = buffer.split("\n");
    buffer = lines.pop() ?? "";
    for (const line of lines) onLine(line);
  });
  child.stderr.on("data", (chunk: Buffer) => {
    stderr += chunk.toString("utf8");
  });

  let timedOut = false;
  const timer = setTimeout(() => {
    timedOut = true;
    child.kill("SIGTERM");
  }, timeoutMs);

  const code: number = await new Promise((resolve, reject) => {
    child.on("error", reject);
    child.on("close", (c) => resolve(c ?? 1));
    ctx.signal.addEventListener("abort", () => child.kill("SIGTERM"), { once: true });
  });
  clearTimeout(timer);

  if (buffer.trim()) onLine(buffer);

  if (ctx.signal.aborted) throw new Error("cancelled by user");
  if (timedOut) throw new Error(`opencode timed out after ${Math.round(timeoutMs / 1000)}s`);
  if (code !== 0) {
    // The CLI reports actionable failures on stdout as error events, not stderr.
    const detail = stdoutError || stderr.split("\n").filter(Boolean).slice(-6).join("\n") || "no output";
    throw new Error(`opencode exited with ${code}: ${detail}`);
  }

  ctx.emit("run.progress", { message: "Committing harness changes", step: 2, total: 3 });

  await git(ctx.worktree, "add", "-A");
  const status = await git(ctx.worktree, "status", "--porcelain");
  if (!status) {
    return { summary: lastText.slice(0, 400) || "OpenCode finished without file changes." };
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
    summary: `${lastText.slice(0, 240) || "Completed"} (commit ${sha.slice(0, 7)}, ${toolCalls} tool calls)`,
  };
};
