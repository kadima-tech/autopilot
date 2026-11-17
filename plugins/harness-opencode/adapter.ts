import { mkdir } from "node:fs/promises";
import path from "node:path";
import { applyProfile } from "../../workers/runtime-agent/src/profile";
import { agentToolEnv } from "../../workers/runtime-agent/src/tools";
import { credentialEnv, failMessage, finalizeRun, harnessBinary, runHarness, sessionHome } from "../../workers/runtime-agent/src/adapters/shared";
import type { Adapter, AdapterContext } from "../../workers/runtime-agent/src/adapters/types";
import { editFromDiff, ToolCalls, worktreePath } from "../../workers/runtime-agent/src/adapters/tool-calls";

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
async function stateHome(ctx: AdapterContext): Promise<string> {
  // Workstream-scoped: OpenCode keeps its sessions in XDG_DATA_HOME, so a
  // per-run directory would make the next turn's `--session <id>` unresolvable.
  const home = await sessionHome(ctx, "opencode-home");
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
    callID?: string;
    state?: {
      status?: string;
      input?: Record<string, unknown>;
      output?: string;
      error?: string;
      title?: string;
      time?: { start?: number; end?: number };
      /** Tool-specific: a shell's `exit`, an edit's unified `diff`. */
      metadata?: { exit?: number; diff?: string; filediff?: { file?: string } };
    };
  };
}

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
  const prompt = ctx.prompt.combined;

  const home = await stateHome(ctx);
  ctx.emit("run.progress", { message: `Starting OpenCode (${model})`, step: 1, total: 3 });

  // An imported profile wins over the ambient config: that is the point of
  // selecting one. Applied before spawning so the harness reads it at startup.
  const profileEnv = ctx.profile ? await applyProfile(ctx.worktree, ctx.profile, ctx.workspaceKind) : {};
  const toolEnv = await agentToolEnv(ctx);

  const env: NodeJS.ProcessEnv = {
    ...process.env,
    ...profileEnv,
    ...toolEnv,
    ...credentialEnv(ctx),
    // Isolate harness state per run; see stateHome().
    XDG_DATA_HOME: path.join(home, "data"),
    XDG_CACHE_HOME: path.join(home, "cache"),
    XDG_STATE_HOME: path.join(home, "state"),
    // Keep harness output machine-readable and never interactive.
    NO_COLOR: "1",
    CI: "1",
  };

  const stream = openCodeStream(ctx);

  const result = await runHarness({
    binary,
    args: [
      "run",
      "--format",
      "json",
      "--dir",
      ctx.worktree,
      "-m",
      model,
      ...(ctx.resumeSessionId ? ["--session", ctx.resumeSessionId] : []),
      prompt,
    ],
    cwd: ctx.worktree,
    env,
    signal: ctx.signal,
    onLine: stream.onLine,
    ctx,
  });

  if (result.aborted) throw new Error("cancelled by user");
  if (result.timeout) throw new Error(failMessage(result, "opencode", ""));
  if (result.code !== 0) {
    // The CLI reports actionable failures on stdout as error events, not stderr.
    const detail = stream.lastError || result.stderr.split("\n").filter(Boolean).slice(-6).join("\n") || "no output";
    throw new Error(`opencode exited with ${result.code}: ${detail}`);
  }

  // One commit path for every adapter: finalizeRun also excludes .autopilot/
  // scratch and any platform-materialised attachments from the commit.
  return finalizeRun(ctx, {
    lastText: stream.lastText,
    toolCalls: stream.tools.count,
    fallbackSummary: "OpenCode finished without file changes.",
  });
};

/** Maps `opencode run --format json` lines to events; `runOpenCode` reads what it gathered. */
export function openCodeStream(ctx: Pick<AdapterContext, "emit" | "resumeSessionId" | "worktree">) {
  const tools = new ToolCalls(ctx.emit);
  const stream = { lastText: "", lastError: "", tools, onLine };
  let reportedSession = false;

  const onEvent = (evt: OpenCodeEvent) => {
    const type = String(evt.type ?? "");
    const part = evt.part;

    const sessionId = (evt as unknown as { sessionID?: string }).sessionID;
    if (!reportedSession && sessionId) {
      reportedSession = true;
      ctx.emit("session.started", { sessionId, resumable: true, resumed: Boolean(ctx.resumeSessionId) });
    }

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
        stream.lastText = text;
        ctx.emit("agent.message", { text });
      }
      return;
    }

    if (type === "tool_use") {
      const state = part?.state ?? {};
      const { start, end } = state.time ?? {};
      const diff = state.metadata?.diff;
      const file = worktreePath(ctx.worktree, String(state.metadata?.filediff?.file ?? state.input?.filePath ?? ""));
      // The CLI prints a tool part once, when the call has finished.
      tools.completed(
        { callId: part?.callID, name: part?.tool ?? "tool", args: state.input },
        {
          ok: state.status !== "error",
          output: state.output ?? state.error,
          exitCode: state.metadata?.exit,
          durationMs: typeof start === "number" && typeof end === "number" ? end - start : undefined,
          edit: typeof diff === "string" && diff && file ? editFromDiff(file, diff) : undefined,
        },
      );
      if (state.title) {
        ctx.emit("run.progress", { message: `${part?.tool ?? "tool"}: ${state.title}` });
      }
      return;
    }

    if (type === "error") {
      const message = evt.error?.data?.message ?? evt.error?.name ?? "unknown error";
      stream.lastError = evt.error?.data?.ref ? `${message} (ref ${evt.error.data.ref})` : message;
      ctx.emit("agent.message", { text: `Error: ${stream.lastError}` });
      return;
    }

    if (type === "step_finish") {
      const reason = (evt.part as unknown as { reason?: string })?.reason;
      if (reason && reason !== "stop") {
        ctx.emit("run.progress", { message: `step ${reason}`, step: 1, total: 3 });
      }
    }
  };

  function onLine(line: string) {
    if (!line.trim()) return;
    try {
      onEvent(JSON.parse(line) as OpenCodeEvent);
    } catch {
      /* Harness may print non-JSON noise; ignore it. */
    }
  }

  return stream;
}
