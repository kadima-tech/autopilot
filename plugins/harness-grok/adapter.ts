import { existsSync } from "node:fs";
import { rm } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { applyProfile } from "../../workers/runtime-agent/src/profile";
import { agentToolEnv } from "../../workers/runtime-agent/src/tools";
import { credentialEnv, extraArgs, failMessage, finalizeRun, harnessBinary, harnessModel, isolatedHome, linkInto, listSetting, runHarness, setting, vaultCredential } from "../../workers/runtime-agent/src/adapters/shared";
import type { Adapter, AdapterContext } from "../../workers/runtime-agent/src/adapters/types";
import { ToolCalls } from "../../workers/runtime-agent/src/adapters/tool-calls";

/**
 * Grok Build.
 *
 * Non-interactive shape: `grok -p <prompt> --output-format streaming-json`.
 * Unlike the others, Grok takes the working directory as an explicit flag
 * (`--cwd`) rather than only inheriting it, so both are set.
 *
 * Approval is the sharp edge: headless runs cannot answer prompts, and
 * Autopilot's gate has already decided the run may execute, so
 * `--always-approve` is always passed. Approvals belong to the platform, not to
 * a per-harness setting that can silently stall a run.
 */
export const runGrok: Adapter = async (ctx: AdapterContext) => {
  const binary = harnessBinary("grok", "grok");
  const prompt = ctx.prompt.combined;
  const model = harnessModel(ctx, "grok");
  const allow = listSetting(ctx, "allow");

  const args = ["-p", prompt, "--output-format", "streaming-json", "--cwd", ctx.worktree, "--always-approve"];
  if (model) args.push("--model", model);
  for (const rule of allow) args.push("--allow", rule);
  args.push(...extraArgs(ctx));

  const usingVault = vaultCredential(ctx);
  // A subscription run never reads a local login and never holds a refresh
  // token: Grok re-runs our helper, which asks the broker for a token.
  const usingBroker = ctx.billing?.mode === "subscription";
  if (usingBroker && (!ctx.broker || !ctx.controlBase)) {
    throw new Error(
      "subscription usage is selected but the control plane did not issue a broker capability; start a new run or switch the run to API credits",
    );
  }
  const ambient = process.env.GROK_HOME || path.join(process.env.HOME ?? "", ".grok");
  // A profile runs as the identity of the directory it was imported from.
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
  const { home } = await isolatedHome(ctx, "grok-home", credentials);
  const profileEnv = ctx.profile ? await applyProfile(ctx.worktree, ctx.profile, ctx.workspaceKind) : {};
  const toolEnv = await agentToolEnv(ctx);
  const grokHome = profileEnv.GROK_HOME ?? home;
  const linked = usingVault || usingBroker ? [] : await linkInto(grokHome, credentials);
  if (linked.length) ctx.emit("run.progress", { message: `Grok credentials linked: ${linked.join(", ")}` });
  if (usingVault) {
    ctx.emit("run.progress", {
      message: `Using the profile credential ${ctx.credential!.envVar}; no local Grok auth.json is read.`,
    });
  }
  if (usingBroker) {
    // A stale login from an earlier credits run must not shadow the broker.
    await rm(path.join(grokHome, "auth.json"), { force: true }).catch(() => undefined);
    ctx.emit("run.progress", {
      message: `Billing: ${ctx.billing!.label}. Grok mints through the credential broker; no local login is read.`,
    });
  }

  const env: NodeJS.ProcessEnv = {
    ...process.env,
    ...profileEnv,
    ...toolEnv,
    ...credentialEnv(ctx),
    GROK_HOME: grokHome,
    XDG_CACHE_HOME: process.env.XDG_CACHE_HOME || home,
    NO_COLOR: "1",
  };
  if (usingBroker) {
    // An ambient API key would silently switch the run to credits, which is
    // exactly the fallback the ticket forbids.
    delete env.XAI_API_KEY;
    delete env.GROK_CODE_XAI_API_KEY;
    const helper = fileURLToPath(new URL("../../workers/runtime-agent/scripts/broker-mint-helper.mjs", import.meta.url));
    env.GROK_AUTH_PROVIDER_COMMAND = `${JSON.stringify(process.execPath)} ${JSON.stringify(helper)}`;
    env.GROK_AUTH_PROVIDER_LABEL = "Autopilot broker";
    env.AUTOPILOT_BROKER_MINT_URL = `${ctx.controlBase!.replace(/\/+$/, "")}/api/broker/mint`;
    env.AUTOPILOT_BROKER_MINT_TOKEN = ctx.broker!.token;
    env.AUTOPILOT_BROKER_BUDGET_MS = "3500";
  }

  ctx.emit("run.progress", { message: `Starting Grok Build (${model ?? "default model"})`, step: 1, total: 3 });

  const stream = grokStream(ctx);

  const result = await runHarness({ binary, args, cwd: ctx.worktree, env, signal: ctx.signal, onLine: stream.onLine, ctx });
  if (result.code !== 0) throw new Error(failMessage(result, "grok", stream.lastError));

  return finalizeRun(ctx, {
    lastText: stream.lastText,
    toolCalls: stream.tools.count,
    fallbackSummary: "Grok finished without file changes.",
  });
};

/** Maps Grok's streaming-json lines to events; `runGrok` reads what it gathered. */
export function grokStream(ctx: Pick<AdapterContext, "emit">, now?: () => number) {
  const tools = new ToolCalls(ctx.emit, now);
  const stream = { lastText: "", lastError: "", tools, onLine };

  function onLine(line: string) {
    let event: any;
    try {
      event = JSON.parse(line);
    } catch {
      // streaming-json should always parse; fall back to treating it as text.
      if (line.trim()) {
        stream.lastText = line.trim();
        ctx.emit("agent.message", { text: stream.lastText });
      }
      return;
    }

    const type = String(event.type ?? "");

    if (type === "error") {
      stream.lastError = String(event.message ?? event.error ?? "unknown error");
      ctx.emit("agent.message", { text: `Error: ${stream.lastError}` });
      return;
    }

    // Tolerant by design: Grok's stream carries message/tool blocks in shapes
    // that have already changed once, so text and tool content are extracted
    // structurally rather than by exact event name. Reasoning is separate from
    // the answer wherever the stream names it.
    const reasoning =
      event.reasoning ?? event.thinking ?? (/reason|think|thought/i.test(type) ? (event.text ?? event.content ?? event.delta?.text) : undefined);
    if (typeof reasoning === "string" && reasoning.trim()) {
      ctx.emit("agent.thinking", { text: reasoning });
      return;
    }

    const text = event.text ?? event.content ?? event.delta?.text ?? event.message?.text;
    if (typeof text === "string" && text.trim()) {
      stream.lastText = text;
      ctx.emit("agent.message", { text });
      return;
    }

    const tool = event.tool ?? event.name ?? event.call?.tool ?? event.message?.tool;
    if (tool || /tool/i.test(type)) tools.observe(event);
  }

  return stream;
}
