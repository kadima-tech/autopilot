import { mkdir, readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { openshellEnabled } from "../../workers/runtime-agent/src/openshell";
import { agentToolEnv } from "../../workers/runtime-agent/src/tools";import { probeSandboxBackend, sandboxFallbackAllowed } from "../../workers/runtime-agent/src/sandbox";
import { credentialEnv, extraArgs, failMessage, finalizeRun, harnessBinary, runHarness, sessionHome, setting, vaultCredential, writableGitDirs } from "../../workers/runtime-agent/src/adapters/shared";
import type { Adapter, AdapterContext } from "../../workers/runtime-agent/src/adapters/types";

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
/**
 * Make the headless profile use the configured model route.
 *
 * DSH's shipped headless profile targets `deepseek-official` (API key), while the
 * desktop app is signed in as an account. The patch layer is how a profile
 * changes that, so the adapter writes it once and reports what it did.
 */
async function ensureRoute(
  home: string,
  profileName: string,
  provider: string | undefined,
  effort: string | undefined,
  log: (msg: string) => void,
): Promise<void> {
  if (!provider) return;
  const dir = path.join(home, "profiles", profileName);
  const patchPath = path.join(dir, "cordis.patch.yml");
  try {
    await mkdir(dir, { recursive: true });
    const existing = await readFile(patchPath, "utf8").catch(() => "[]\n");
    if (existing.includes("agent-default-model") && existing.includes(provider)) return;
    const patch = [
      "- id: agent-default-model",
      '  name: "@deepseek-ai/dsh-agent-default-model"',
      "  config:",
      `    provider: ${provider}`,
      "    model: deepseek-flash",
      `    reasoningEffort: ${effort ?? "high"}`,
      "",
    ].join("\n");
    await writeFile(patchPath, patch, "utf8");
    log(`dsh: routed ${profileName} profile to ${provider}`);
  } catch (err) {
    // A read-only home is fatal for DSH anyway; surface it as a run error rather
    // than silently running with the wrong route.
    throw new Error(
      `DSH_HOME (${home}) is not writable — DSH needs to own its home: ${
        err instanceof Error ? err.message : String(err)
      }`,
    );
  }
}

/** The route that authenticates with an API key. */
const KEY_ROUTE = "deepseek-official";
/** The route that authenticates through the desktop app's own sign-in. */
const ACCOUNT_ROUTE = "deepseek-account";

/**
 * Which DSH route a run takes. An account's stored key can only authenticate
 * the key route, so it wins over the saved setting: a new account's settings
 * start at the field's default, the account route, which then refused every
 * run with "Sign in to DeepSeek". Without a stored key the setting decides,
 * and an unset one follows whether the machine has a key of its own.
 */
export function dshRoute(saved: string | undefined, usingVault: boolean, hasApiKey: boolean): string {
  if (usingVault) return KEY_ROUTE;
  return saved ?? (hasApiKey ? KEY_ROUTE : ACCOUNT_ROUTE);
}

export const runDsh: Adapter = async (ctx: AdapterContext) => {
  const binary =
    harnessBinary("dsh", "dsh");
  const prompt = ctx.prompt.combined;
  const profile = setting(ctx, "profile") ?? "headless";
  // A configured mode is a request, not a guarantee: if the host cannot start a
  // sandbox backend, the harness refuses every shell command rather than running
  // unconfined. Pick a mode this host can honour, and say so in the run.
  let permissionMode = openshellEnabled(ctx) ? "danger-full-access" : setting(ctx, "permissionMode");
  if (!permissionMode) {
    const backend = await probeSandboxBackend();
    if (!backend.usable && sandboxFallbackAllowed()) {
      permissionMode = "danger-full-access";
      ctx.emit("run.progress", {
        message: `Host cannot start a sandbox backend (${backend.detail}) — running with workspace boundary only`,
      });
      ctx.log(`dsh: sandbox unusable, using danger-full-access (${backend.detail})`);
    }
  }
  const approvalPolicy = setting(ctx, "approvalPolicy");
  // Autopilot's approval gate is authoritative. A stored profile can still carry
  // a pre-migration approvalPolicy, so report the override instead of honouring it.
  if (approvalPolicy && approvalPolicy !== "never") {
    ctx.log(`dsh: ignoring configured approval policy "${approvalPolicy}"; approvals are decided by Autopilot`);
  }

  // `workspace-write` makes the worktree writable, but a linked worktree's
  // `.git` file points at Git metadata *outside* that tree. Without these
  // explicit roots, `git fetch`/`git merge` fail with "Operation not permitted"
  // on exactly the runs that need to resolve a merge conflict. Only this run's
  // own admin dir and the shared object/ref store are added — never the primary
  // checkout or another workstream's worktree.
  const gitDirs =
    openshellEnabled(ctx) || permissionMode === "read-only" ? [] : await writableGitDirs(ctx.worktree);
  const args = ["--profile", profile, "--json"];
  for (const dir of [...new Set([ctx.worktree, ...gitDirs])]) args.push("--add-dir", dir);
  // Continue the workstream's own conversation when there is one.
  if (ctx.resumeSessionId) args.push("--session-id", ctx.resumeSessionId);
  if (permissionMode) args.push("--permission-mode", permissionMode);
  // The platform has already approved this run. DSH must never stop to ask,
  // because there is no interactive person attached to a headless run.
  args.push("--approval-policy", "never");
  args.push(...extraArgs(ctx), prompt);

  // Unlike the other harnesses, DSH is *not* isolated per run.
  //
  // Its credential service is bound to its own home: copying the credential file
  // elsewhere leaves the account route unable to authenticate ("Sign in to
  // DeepSeek…"), which was verified the hard way. So it runs against its real
  // home, and the requirement is simply that the home be writable.
  // Two viable homes, and the choice is forced by how authentication works:
  //  * with a vault credential (or an ambient DEEPSEEK_API_KEY), a per-run home
  //    inside the workstream's git dir — isolated, writable anywhere, and
  //    independent of the desktop app;
  //  * without one, the app's own home, because the account route authenticates
  //    through the credential service that lives there.
  const usingVault = vaultCredential(ctx);
  const hasApiKey = usingVault || Boolean(process.env.DEEPSEEK_API_KEY);
  let home: string;
  if (hasApiKey) {
    home = await sessionHome(ctx, "dsh-home");
  } else {
    home = process.env.DSH_HOME || path.join(process.env.HOME ?? "", ".dsh");
  }

  const provider = dshRoute(setting(ctx, "provider"), usingVault, hasApiKey);
  await ensureRoute(home, profile, provider, setting(ctx, "effort"), ctx.log);
  if (usingVault) {
    ctx.emit("run.progress", {
      message: `Using the profile credential ${ctx.credential!.envVar}; running the isolated ${provider} route.`,
    });
  }

  const toolEnv = await agentToolEnv(ctx);
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    ...toolEnv,
    ...credentialEnv(ctx),
    DSH_HOME: home,
    NO_COLOR: "1",
  };

  ctx.emit("run.progress", { message: `Starting DeepSeek Harness (profile ${profile})`, step: 1, total: 3 });

  let lastText = "";
  let lastError = "";
  let toolCalls = 0;
  const toolNames = new Map<string, string>();

  const onLine = (line: string) => {
    let event: any;
    try {
      event = JSON.parse(line);
    } catch {
      return;
    }

    switch (event.type) {
      case "session": {
        const sessionId = String(event.sessionId ?? "");
        if (sessionId) {
          ctx.emit("session.started", { sessionId, resumable: true, resumed: Boolean(ctx.resumeSessionId) });
        }
        ctx.emit("run.progress", { message: `DSH session ${sessionId.slice(0, 18)}` });
        return;
      }
      case "status":
        ctx.emit("run.progress", { message: `DSH ${String(event.phase ?? "working")}` });
        return;
      case "thinking": {
        // DSH projects committed model reasoning as `thinking`; it is not the
        // answer and must never be rendered as one.
        const text = String(event.text ?? "");
        if (text.trim()) ctx.emit("agent.thinking", { text });
        return;
      }
      case "text": {
        const text = String(event.text ?? "");
        if (text.trim()) {
          lastText = text;
          ctx.emit("agent.message", { text });
        }
        return;
      }
      case "tool_call": {
        toolCalls += 1;
        const name = String(event.tool ?? event.name ?? "tool");
        if (typeof event.callId === "string") toolNames.set(event.callId, name);
        ctx.emit("tool.call", {
          name,
          args: asRecord(event.input ?? event.arguments),
          ok: true,
          output: "",
        });
        return;
      }
      case "tool_result": {
        const name = toolNames.get(String(event.callId ?? "")) ?? "tool";
        const status = String(event.status ?? "completed");
        ctx.emit("tool.call", {
          name,
          args: {},
          ok: status !== "error",
          output: String(event.result ?? event.output ?? "").slice(0, 2000),
        });
        return;
      }
      case "final": {
        const kind = String(event.reason?.kind ?? "");
        if (kind === "error") {
          lastError = String(event.reason?.error?.message ?? "run failed");
          ctx.emit("agent.message", { text: `Error: ${lastError}` });
        } else if (typeof event.text === "string" && event.text.trim()) {
          // `text` events already carried the streamed answer; only emit the
          // terminal answer when it adds something (e.g. the uncapped tail).
          const duplicate = event.text === lastText;
          lastText = event.text;
          if (!duplicate) ctx.emit("agent.message", { text: lastText, final: true });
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
            args: asRecord(event.input ?? event.tool?.input ?? event.arguments),
            ok: event.status !== "error",
            output: String(event.output ?? "").slice(0, 2000),
          });
        }
      }
    }
  };

  const result = await runHarness({ binary, args, cwd: ctx.worktree, env, signal: ctx.signal, onLine, ctx });
  if (result.code !== 0) throw new Error(failMessage(result, "dsh", lastError));

  return finalizeRun(ctx, { lastText, toolCalls, fallbackSummary: "DeepSeek Harness finished without file changes." });
};

/** Tool arguments must be an object: the event contract rejects scalars. */
function asRecord(value: unknown): Record<string, unknown> {
  return value && typeof value === "object" && !Array.isArray(value) ? (value as Record<string, unknown>) : {};
}
