import path from "node:path";
import { agentToolEnv } from "../../workers/runtime-agent/src/tools";
import { extraArgs, failMessage, finalizeRun, harnessBinary, harnessModel, runHarness, sessionHome, setting } from "../../workers/runtime-agent/src/adapters/shared";
import type { Adapter, AdapterContext } from "../../workers/runtime-agent/src/adapters/types";

/**
 * Antigravity (the Gemini CLI successor, binary `agy`).
 *
 * Non-interactive shape: `agy -p <prompt>`. Print mode writes the answer to
 * stdout as text rather than a JSON stream, so the parser treats unknown lines
 * as assistant text and only interprets anything that parses as JSON.
 *
 * `--dangerously-skip-permissions` is always passed: Autopilot's approval gate
 * has already decided this run may execute, and an unattended run has nobody to
 * answer a permission prompt.
 */
export const runAntigravity: Adapter = async (ctx: AdapterContext) => {
  const binary = harnessBinary("antigravity", "agy");
  const prompt = ctx.prompt.combined;
  const mode = setting(ctx, "mode") ?? "accept-edits";
  const effort = setting(ctx, "effort") ?? "medium";
  const model = harnessModel(ctx, "antigravity");

  // agy creates a log directory under the user's home on startup, which dies on
  // read-only homes; pointing it at the run's state dir removes that failure mode.
  const home = await sessionHome(ctx, "agy-home");
  const args = ["-p", prompt, "--mode", mode, "--effort", effort, "--log-file", path.join(home, "agy.log")];
  if (model) args.push("--model", model);
  args.push("--dangerously-skip-permissions");
  args.push(...extraArgs(ctx));

  const toolEnv = await agentToolEnv(ctx);
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    ...toolEnv,
    NO_COLOR: "1",
    CI: "1",
  };

  ctx.emit("run.progress", { message: `Starting Antigravity (${mode}, effort ${effort})`, step: 1, total: 3 });

  let lastText = "";
  let lastError = "";
  let toolCalls = 0;

  const onLine = (line: string) => {
    let event: any = null;
    try {
      event = JSON.parse(line);
    } catch {
      /* plain text output */
    }

    if (event) {
      const type = String(event.type ?? "");
      if (type === "error") {
        lastError = String(event.message ?? event.error ?? "unknown error");
        ctx.emit("agent.message", { text: `Error: ${lastError}` });
        return;
      }
      const reasoning =
        event.reasoning ??
        event.thinking ??
        (/reason|think|thought/i.test(type) ? (event.text ?? event.content ?? event.message?.text) : undefined);
      if (typeof reasoning === "string" && reasoning.trim()) {
        ctx.emit("agent.thinking", { text: reasoning });
        return;
      }
      const text = event.text ?? event.content ?? event.message?.text;
      if (typeof text === "string" && text.trim()) {
        lastText = text;
        ctx.emit("agent.message", { text });
        return;
      }
      if (event.tool || /tool/i.test(type)) {
        toolCalls += 1;
        ctx.emit("tool.call", {
          name: String(event.tool ?? event.name ?? "tool"),
          args: event.arguments ?? event.input ?? {},
          ok: event.status !== "error",
          output: String(event.output ?? "").slice(0, 2000),
        });
      }
      return;
    }

    const text = line.trim();
    if (!text) return;
    lastText = text;
    ctx.emit("agent.message", { text });
  };

  const result = await runHarness({ binary, args, cwd: ctx.worktree, env, signal: ctx.signal, onLine, ctx });
  if (result.code !== 0) throw new Error(failMessage(result, "agy", lastError));

  return finalizeRun(ctx, { lastText, toolCalls, fallbackSummary: "Antigravity finished without file changes." });
};
