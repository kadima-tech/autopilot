import { existsSync } from "node:fs";
import path from "node:path";
import { applyProfile } from "../profile";
import { agentToolEnv } from "../tools";
import { credentialEnv, extraArgs, failMessage, finalizeRun, harnessBinary, harnessModel, isolatedHome, linkInto, listSetting, runHarness, setting, vaultCredential } from "./shared";
import type { Adapter, AdapterContext } from "./types";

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
  const ambient = process.env.GROK_HOME || path.join(process.env.HOME ?? "", ".grok");
  // A profile runs as the identity of the directory it was imported from.
  const profileSource = ctx.profile?.sourcePath;
  const credentialSource = profileSource && existsSync(profileSource) ? profileSource : ambient;
  const credentials = usingVault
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
  const linked = usingVault ? [] : await linkInto(grokHome, credentials);
  if (linked.length) ctx.emit("run.progress", { message: `Grok credentials linked: ${linked.join(", ")}` });
  if (usingVault) {
    ctx.emit("run.progress", {
      message: `Using the profile credential ${ctx.credential!.envVar}; no local Grok auth.json is read.`,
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

  ctx.emit("run.progress", { message: `Starting Grok Build (${model ?? "default model"})`, step: 1, total: 3 });

  let lastText = "";
  let lastError = "";
  let toolCalls = 0;

  const onLine = (line: string) => {
    let event: any;
    try {
      event = JSON.parse(line);
    } catch {
      // streaming-json should always parse; fall back to treating it as text.
      if (line.trim()) {
        lastText = line.trim();
        ctx.emit("agent.message", { text: lastText });
      }
      return;
    }

    const type = String(event.type ?? "");

    if (type === "error") {
      lastError = String(event.message ?? event.error ?? "unknown error");
      ctx.emit("agent.message", { text: `Error: ${lastError}` });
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
      lastText = text;
      ctx.emit("agent.message", { text });
      return;
    }

    const tool = event.tool ?? event.name ?? event.call?.tool ?? event.message?.tool;
    if (tool || /tool/i.test(type)) {
      toolCalls += 1;
      ctx.emit("tool.call", {
        name: String(tool ?? "tool"),
        args: event.arguments ?? event.input ?? event.call?.arguments ?? {},
        ok: event.status !== "error",
        output: String(event.output ?? event.result ?? "").slice(0, 2000),
      });
    }
  };

  const result = await runHarness({ binary, args, cwd: ctx.worktree, env, signal: ctx.signal, onLine, ctx });
  if (result.code !== 0) throw new Error(failMessage(result, "grok", lastError));

  return finalizeRun(ctx, { lastText, toolCalls, fallbackSummary: "Grok finished without file changes." });
};
