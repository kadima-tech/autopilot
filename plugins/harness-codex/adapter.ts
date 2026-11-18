import { existsSync } from "node:fs";
import { rm } from "node:fs/promises";
import path from "node:path";
import { BROKER_REFRESH_BUDGET_MS } from "@autopilot/contracts";
import { mintAccessToken } from "../../workers/runtime-agent/src/broker-client";
import { codexToolItem, runCodexAppServer, type CodexToolItem } from "./codex-app-server";
import { openshellEnabled } from "../../workers/runtime-agent/src/openshell";
import { applyProfile } from "../../workers/runtime-agent/src/profile";
import { agentToolEnv } from "../../workers/runtime-agent/src/tools";
import { probeSandboxBackend, sandboxFallbackAllowed } from "../../workers/runtime-agent/src/sandbox";
import { sandboxConfig, writableRootsFor } from "./sandbox-config";
import { credentialEnv, extraArgs, failMessage, finalizeRun, harnessBinary, harnessModel, isolatedHome, linkInto, runHarness, setting, vaultCredential } from "../../workers/runtime-agent/src/adapters/shared";
import type { Adapter, AdapterContext } from "../../workers/runtime-agent/src/adapters/types";
import { ToolCalls } from "../../workers/runtime-agent/src/adapters/tool-calls";

/**
 * Codex CLI.
 *
 * Non-interactive shape: `codex exec --json`. Events are item-based:
 * `item.completed` wraps `item.type` of agent_message / file_change /
 * command_execution / mcp_tool_call, so one parser handles all tool kinds.
 *
 * `--skip-git-repo-check` matters: the platform hands Codex a worktree that git
 * knows about, but Codex's own idea of "a repo" is stricter and would otherwise
 * reject a fresh worktree.
 */
/**
 * Build the Codex invocation.
 *
 * `codex exec resume` accepts a narrower option set than `codex exec`: it has no
 * `-C` and no `-s`. Passing them made every resumed run die with "unexpected
 * argument '-C' found" — and a session that timed out could never be continued.
 * Resume already runs in the worktree (it is the process cwd), and the sandbox
 * is expressed as configuration instead.
 */
export function codexArgs(options: {
  resumeSessionId: string | null;
  worktree: string;
  sandbox: string;
  writableRoots?: readonly string[];
  model: string | null;
  images: string[];
  extra: string[];
  prompt: string;
}): string[] {
  const resuming = Boolean(options.resumeSessionId);
  const args = [
    "exec",
    ...(resuming ? ["resume", String(options.resumeSessionId)] : []),
    "--json",
    "--skip-git-repo-check",
    ...(resuming ? [] : ["-C", options.worktree, "-s", options.sandbox]),
  ];

  // Autopilot's approval gate has already decided this run may execute. A Codex
  // approval request would only stall a headless run, so it never asks.
  args.push("-c", 'approval_policy="never"');
  args.push(...sandboxConfig(options.sandbox, options.writableRoots));

  if (resuming) {
    if (options.sandbox === "danger-full-access") args.push("--dangerously-bypass-approvals-and-sandbox");
    else args.push("-c", `sandbox_mode="${options.sandbox}"`);
  }

  if (options.model) args.push("-m", options.model);
  // Codex can attach images natively, which is more reliable than asking it to
  // read a path. The files are already materialised in the worktree.
  for (const image of options.images) args.push("--image", image);
  args.push(...options.extra, options.prompt);
  return args;
}

export const runCodex: Adapter = async (ctx: AdapterContext) => {
  const binary = harnessBinary("codex", "codex");
  const prompt = ctx.prompt.combined;
  // OpenShell is the boundary, so Codex's own sandbox is redundant and is the
  // part that breaks `bash` on machines without a usable sandbox backend.
  let sandbox = openshellEnabled(ctx) ? "danger-full-access" : setting(ctx, "sandbox");
  if (!sandbox) {
    const backend = await probeSandboxBackend();
    const fallback = !backend.usable && sandboxFallbackAllowed();
    sandbox = backend.usable || !fallback ? "workspace-write" : "danger-full-access";
    if (fallback) {
      ctx.emit("run.progress", {
        message: `Host cannot start a sandbox backend (${backend.detail}) — running with workspace boundary only`,
      });
      ctx.log(`codex: sandbox unusable, using danger-full-access (${backend.detail})`);
    }
  }
  const approval = setting(ctx, "approvalPolicy") ?? "never";
  // Autopilot's approval gate is authoritative. A stored profile can still carry
  // a pre-migration approvalPolicy, so report the override instead of honouring it.
  if (approval !== "never") {
    ctx.log(`codex: ignoring configured approval policy "${approval}"; approvals are decided by Autopilot`);
  }
  const model = harnessModel(ctx, "codex");
  // A subscription run is the app-server path, never `codex exec`: exec
  // refreshes ChatGPT auth itself and would become a second refresher.
  const usingBroker = ctx.billing?.mode === "subscription";
  if (usingBroker && (!ctx.broker || !ctx.controlBase)) {
    throw new Error(
      "subscription usage is selected but the control plane did not issue a broker capability; start a new run or switch the run to API credits",
    );
  }

  // Codex keeps auth in CODEX_HOME, so the per-run home links the real one's
  // credentials through rather than copying them. An imported profile must use
  // the auth from the directory it snapshotted, not the ambient one. A profile
  // with a vault credential instead supplies OPENAI_API_KEY to this one child;
  // no auth.json is linked, so the machine login cannot take over.
  const usingVault = !usingBroker && vaultCredential(ctx);
  const ambient = process.env.CODEX_HOME || path.join(process.env.HOME ?? "", ".codex");
  const profileSource = ctx.profile?.sourcePath;
  const credentialSource = profileSource && existsSync(profileSource) ? profileSource : ambient;
  const credentials = usingVault || usingBroker
    ? []
    : ctx.profile
      ? [{ from: path.join(credentialSource, "auth.json") }]
      : [
          { from: path.join(credentialSource, "auth.json") },
          { from: path.join(credentialSource, "config.toml") },
        ];
  const { home } = await isolatedHome(ctx, "codex-home", credentials);
  const profileEnv = ctx.profile ? await applyProfile(ctx.worktree, ctx.profile, ctx.workspaceKind) : {};
  const toolEnv = await agentToolEnv(ctx);
  const args = codexArgs({
    resumeSessionId: ctx.resumeSessionId ?? null,
    worktree: ctx.worktree,
    sandbox,
    writableRoots: writableRootsFor(toolEnv),
    model: model ?? null,
    images: (ctx.task.attachments ?? []).map((attachment) => attachment.path).filter(Boolean) as string[],
    extra: extraArgs(ctx),
    prompt,
  });
  // A settings-only profile supplies an empty directory; the login still has to
  // come from the machine.
  const codexHome = profileEnv.CODEX_HOME ?? home;
  const linked = usingVault || usingBroker ? [] : await linkInto(codexHome, credentials);
  if (linked.length) ctx.emit("run.progress", { message: `Codex credentials linked: ${linked.join(", ")}` });
  if (usingVault) {
    ctx.emit("run.progress", {
      message: `Using the profile credential ${ctx.credential!.envVar}; no local Codex auth.json is read.`,
    });
  }
  if (usingBroker) {
    // A machine login or an ambient API key would defeat the broker: the first
    // would refresh the lineage locally, the second would silently switch the
    // run to credits.
    await rm(path.join(codexHome, "auth.json"), { force: true }).catch(() => undefined);
    ctx.emit("run.progress", {
      message: `Billing: ${ctx.billing!.label}. Codex runs through the app-server chatgptAuthTokens mode; no local auth.json is read.`,
    });
  }

  const env: NodeJS.ProcessEnv = {
    ...process.env,
    ...profileEnv,
    ...toolEnv,
    ...(usingBroker ? {} : credentialEnv(ctx)),
    CODEX_HOME: codexHome,
    XDG_CACHE_HOME: process.env.XDG_CACHE_HOME || home,
    NO_COLOR: "1",
  };
  if (usingBroker) {
    delete env.OPENAI_API_KEY;
    delete env.CODEX_API_KEY;
    delete env.CODEX_ACCESS_TOKEN;
  }

  if (usingBroker) {
    ctx.emit("run.progress", { message: `Starting Codex app-server (sandbox: ${sandbox})`, step: 1, total: 3 });
    let result: Awaited<ReturnType<typeof runCodexAppServer>>;
    const appServerTools = new ToolCalls(ctx.emit);
    try {
      result = await runCodexAppServer({
        binary,
        cwd: ctx.worktree,
        env,
        model: model ?? null,
        sandbox,
        writableRoots: writableRootsFor(toolEnv),
        prompt,
        images: (ctx.task.attachments ?? []).map((attachment) => attachment.path).filter(Boolean) as string[],
        resumeSessionId: ctx.resumeSessionId ?? null,
        signal: ctx.signal,
        mint: (force: boolean) =>
          mintAccessToken({
            controlBase: ctx.controlBase,
            capability: ctx.broker!,
            timeoutMs: BROKER_REFRESH_BUDGET_MS,
            forceRefresh: force,
          }),
        onEvent: (event) => {
          if (event.type === "message" && event.text) ctx.emit("agent.message", { text: event.text });
          else if (event.type === "thinking" && event.text) ctx.emit("agent.thinking", { text: event.text });
          else if (event.type === "tool" && event.tool) reportCodexTool(appServerTools, event.tool, Boolean(event.started));
          else if (event.type === "progress" && event.text) {
            ctx.emit("run.progress", { message: event.text });
          } else if (event.type === "error" && event.text) {
            ctx.emit("agent.message", { text: `Error: ${event.text}` });
          }
        },
        log: (line) => ctx.log(line),
      });
    } finally {
      // The app-server may persist the short-lived host token in its home. It
      // is not a refresh token, but a worker should not leave even that behind.
      await rm(path.join(codexHome, "auth.json"), { force: true }).catch(() => undefined);
    }
    if (result.sessionId) {
      ctx.emit("session.started", {
        sessionId: result.sessionId,
        resumable: true,
        resumed: Boolean(ctx.resumeSessionId),
      });
    }
    return finalizeRun(ctx, {
      lastText: result.lastText,
      toolCalls: result.toolCalls,
      fallbackSummary: "Codex finished without file changes.",
    });
  }

  ctx.emit("run.progress", { message: `Starting Codex (sandbox: ${sandbox})`, step: 1, total: 3 });

  const stream = codexExecStream(ctx);

  const result = await runHarness({ binary, args, cwd: ctx.worktree, env, signal: ctx.signal, onLine: stream.onLine, ctx });
  if (result.code !== 0) throw new Error(failMessage(result, "codex", stream.lastError));

  return finalizeRun(ctx, {
    lastText: stream.lastText,
    toolCalls: stream.tools.count,
    fallbackSummary: "Codex finished without file changes.",
  });
};

function reportCodexTool(tools: ToolCalls, tool: CodexToolItem, started: boolean): void {
  if (started) tools.started(tool);
  else tools.completed(tool, tool);
}

/** Maps `codex exec --json` lines to events; `runCodex` reads what it gathered. */
export function codexExecStream(ctx: Pick<AdapterContext, "emit" | "resumeSessionId">, now?: () => number) {
  const tools = new ToolCalls(ctx.emit, now);
  const stream = { lastText: "", lastError: "", tools, onLine };
  let lastThinking = "";

  function onLine(line: string) {
    let event: any;
    try {
      event = JSON.parse(line);
    } catch {
      return;
    }

    if (event.type === "thread.started") {
      const sessionId = String(event.thread_id ?? "");
      if (sessionId) {
        ctx.emit("session.started", { sessionId, resumable: true, resumed: Boolean(ctx.resumeSessionId) });
      }
      ctx.emit("run.progress", { message: `Codex thread ${sessionId.slice(0, 8)}` });
      return;
    }
    if (event.type === "turn.started") {
      ctx.emit("run.progress", { message: "Codex turn started" });
      return;
    }
    if (event.type === "error") {
      stream.lastError = String(event.message ?? event.error?.message ?? "unknown error");
      ctx.emit("agent.message", { text: `Error: ${stream.lastError}` });
      return;
    }

    const item = event.item;
    if (!item) return;

    if (item.type === "reasoning") {
      // Codex commits reasoning as its own item type. It is scratchpad context,
      // not the answer, so it gets its own event instead of agent.message.
      const text = reasoningText(item);
      if (text && text !== lastThinking) {
        lastThinking = text;
        ctx.emit("agent.thinking", { text });
      }
      return;
    }

    if (item.type === "agent_message" && (event.type === "item.completed" || event.type === "item.updated")) {
      if (String(item.text ?? "").trim()) {
        stream.lastText = String(item.text);
        ctx.emit("agent.message", { text: stream.lastText });
      }
      return;
    }

    const tool = codexToolItem(item);
    if (tool && (event.type === "item.started" || event.type === "item.completed")) {
      reportCodexTool(tools, tool, event.type === "item.started");
      return;
    }

    if (event.type === "item.completed") {
      if (item.type === "file_change") {
        for (const change of item.changes ?? []) {
          ctx.emit("run.progress", { message: `${change.kind ?? "edit"} ${change.path ?? ""}` });
        }
        if (item.status === "failed") stream.lastError = "Codex reported a failed file change";
        return;
      }
      if (item.type === "error") {
        stream.lastError = String(item.message ?? item.text ?? "unknown error");
        ctx.emit("agent.message", { text: `Error: ${stream.lastError}` });
      }
    }
  }

  return stream;
}

/** Codex reasoning items have carried text and summary in different shapes. */
function reasoningText(item: any): string {
  const parts: string[] = [];
  for (const value of [item.text, item.reasoning, item.summary]) {
    if (typeof value === "string" && value.trim()) parts.push(value);
    else if (Array.isArray(value)) {
      for (const part of value) {
        if (typeof part === "string" && part.trim()) parts.push(part);
        else if (typeof part?.text === "string" && part.text.trim()) parts.push(part.text);
      }
    }
  }
  return parts.join("\n");
}
