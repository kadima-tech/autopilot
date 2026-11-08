import { buildPrompt, extraArgs, failMessage, finalizeRun, harnessBinary, runHarness, setting } from "./shared";
import type { Adapter, AdapterContext } from "./types";

/**
 * DeepSeek Harness (`dsh`).
 *
 * Non-interactive shape: `dsh headless --json <task>`. Its stream is
 * session-scoped rather than message-scoped:
 *   {"type":"session", sessionId, cwd}
 *   {"type":"status", phase, turn}
 *   {"type":"final", sessionId, reason:{kind,...}, text}
 *
 * `reason.kind` is the authoritative outcome — an "error" reason arrives with
 * exit code 1 and a message that would otherwise be missed because stdout still
 * looks well-formed.
 */
export const runDsh: Adapter = async (ctx: AdapterContext) => {
  const binary =
    harnessBinary("dsh", "dsh");
  const prompt = buildPrompt(ctx);
  const profile = setting(ctx, "profile") ?? "headless";
  const permissionMode = setting(ctx, "permissionMode");
  const approvalPolicy = setting(ctx, "approvalPolicy");

  const args = ["--profile", profile, "--json", "--add-dir", ctx.worktree];
  if (permissionMode) args.push("--permission-mode", permissionMode);
  if (approvalPolicy) args.push("--approval-policy", approvalPolicy);
  args.push(...extraArgs(ctx), prompt);

  // Unlike the other harnesses, DSH is not isolated per run: its home holds the
  // profile tree, credentials and storages that the app itself manages, and
  // relocating it means re-implementing that model. It runs against its own home,
  // which must therefore be writable — the one requirement worth stating.
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    NO_COLOR: "1",
  };

  ctx.emit("run.progress", { message: `Starting DeepSeek Harness (profile ${profile})`, step: 1, total: 3 });

  let lastText = "";
  let lastError = "";
  let toolCalls = 0;

  const onLine = (line: string) => {
    let event: any;
    try {
      event = JSON.parse(line);
    } catch {
      return;
    }

    switch (event.type) {
      case "session":
        ctx.emit("run.progress", { message: `DSH session ${String(event.sessionId ?? "").slice(0, 18)}` });
        return;
      case "status":
        ctx.emit("run.progress", { message: `DSH ${String(event.phase ?? "working")}` });
        return;
      case "final": {
        const kind = String(event.reason?.kind ?? "");
        if (kind === "error") {
          lastError = String(event.reason?.error?.message ?? "run failed");
          ctx.emit("agent.message", { text: `Error: ${lastError}` });
        } else if (typeof event.text === "string" && event.text.trim()) {
          lastText = event.text;
          ctx.emit("agent.message", { text: lastText });
        }
        return;
      }
      default: {
        // Tool/message events: extract structurally so a shape change degrades
        // to a progress line rather than a lost tool call.
        const text = event.text ?? event.content ?? event.message?.text;
        if (typeof text === "string" && text.trim()) {
          lastText = text;
          ctx.emit("agent.message", { text });
        }
        if (event.tool || event.type === "tool") {
          toolCalls += 1;
          ctx.emit("tool.call", {
            name: String(event.tool?.name ?? event.tool ?? event.name ?? "tool"),
            args: event.tool?.input ?? event.arguments ?? {},
            ok: event.status !== "error",
            output: String(event.output ?? "").slice(0, 2000),
          });
        }
      }
    }
  };

  const result = await runHarness({ binary, args, cwd: ctx.worktree, env, signal: ctx.signal, onLine });
  if (result.code !== 0) throw new Error(failMessage(result, "dsh", lastError));

  return finalizeRun(ctx, { lastText, toolCalls, fallbackSummary: "DeepSeek Harness finished without file changes." });
};
